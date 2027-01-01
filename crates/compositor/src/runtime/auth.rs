//! The lock screen's authentication conversations (#366, P-LK-02): the
//! role GDM's UserVerifier plays for GNOME Shell 51's unlock prompt
//! (`js/gdm/authPrompt.js`, `authServicesLegacy.js`). The shell starts a
//! password and a fingerprint conversation side by side; this module
//! relays each PAM prompt and message of the password conversation
//! (private helper on `tuna-lock`, `pam_backend::begin_conversation`) one
//! question at a time, relays `pam_fprintd`'s messages of the fingerprint
//! conversation (its own private helper on `tuna-lock-fingerprint`, as GDM
//! runs `gdm-fingerprint`), and unlocks only through the shared
//! [`apply_verified_unlock`](Runtime::apply_verified_unlock) grant. Both
//! services run PAM's auth and account stacks; nothing unlocks on a
//! fingerprint match alone (#1162 F5). In a session GDM started a third
//! one may run beside them: web login on GDM's `gdm-switchable-auth`, which
//! offers a URL to log in at, a passkey, SSSD's smart card or several of them,
//! and unlocks only on GDM's own result.
//!
//! Ownership rules (docs/security/lock-conversations.md): each
//! conversation holds its own Slot attempt — the password one the common
//! unlock Slot, the fingerprint and web login ones their own — and answers its
//! `BeginVerification` only when that attempt has retired (helper reaped,
//! or a refused start's probe joined). Every prompt and every grant
//! rechecks the original connection, request and lock epoch; a lock-epoch
//! change, origin loss or unlock cancels. The winner grants only once the
//! common Slot is free, so a fingerprint success waits for the cancelled
//! password helper to retire.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tuna_shell_control::{AuthEvent, AuthService, Secret, SmartcardCertificate};

use super::Runtime;
use crate::auth_owner::{Attempt, MethodKind, Origin, Slot};
use crate::lock::UnlockDecision;
use crate::pam_backend::{ConversationTicket, Verification};
use crate::pam_conversation::{Binding, Offered, Policy, ResponseHandle};
use crate::pam_helper::{Answer, AnswerText, Message, Refusal, Style};

/// GDM 51's `get_generic_error_message` for `gdm-password`
/// (`daemon/gdm-session-worker.c`): what GNOME's lock screen shows after
/// a failed password conversation.
pub(crate) const PASSWORD_FAILED: &str =
    "Sorry, password authentication didn’t work. Please try again.";
/// GDM 51's `get_generic_error_message` for `gdm-smartcard`.
pub(crate) const SMARTCARD_FAILED: &str =
    "Sorry, smart card authentication didn’t work. Please try again.";
/// GDM 51's `get_generic_error_message` for any other service, web login's
/// `gdm-switchable-auth` among them.
pub(crate) const WEB_LOGIN_FAILED: &str = "Sorry, that didn’t work. Please try again.";
/// GDM 51's `get_generic_error_message` for `gdm-fingerprint`.
pub(crate) const FINGERPRINT_FAILED: &str =
    "Sorry, fingerprint authentication didn’t work. Please try again.";
/// GDM 51's `get_max_retries_error_message` for `gdm-fingerprint`, after
/// `PAM_MAXTRIES`.
pub(crate) const FINGERPRINT_MAX_TRIES: &str =
    "You reached the maximum fingerprint authentication attempts, please try another method";
/// GDM 51's `get_friendly_error_message` for `PAM_ACCT_EXPIRED` and
/// `PAM_AUTHTOK_EXPIRED`.
pub(crate) const ACCOUNT_EXPIRED: &str = "Your account was given a time limit that’s now passed.";
/// A verified user the parental session limit keeps out (#1637): the
/// password was right, so none of the messages above.
const PARENTAL_LIMIT_REACHED: &str = "Screen time limit reached. Ask a parent for more time.";

/// GNOME's login-screen settings (shipped with GDM).
const LOGIN_SCREEN_SCHEMA: &str = "org.gnome.login-screen";
/// Whether the fingerprint service may run at all.
const FINGERPRINT_KEY: &str = "enable-fingerprint-authentication";
/// Whether SSSD's mechanisms, web login among them, may run at all.
const SWITCHABLE_KEY: &str = "enable-switchable-authentication";
/// Whether the smart-card service may run at all.
const SMARTCARD_KEY: &str = "enable-smartcard-authentication";

/// The admitted interactive policy for the lock service. A backend phase
/// (one PAM module step between two answers) gets 30 s: pam_unix's fail
/// delay is 2 s and network modules time out well inside it. The whole
/// conversation is capped at 15 minutes; the relay's own 120 s inactivity
/// watch (GNOME's unlock-dialog idle timeout) normally ends it first.
const POLICY: Policy = Policy {
    backend_phase: Duration::from_secs(30),
    total: Duration::from_secs(900),
};

/// The fingerprint service's policy. `pam_fprintd` waits up to its
/// `timeout=` (30 s by default) for one scan between two messages, so a
/// backend phase gets 60 s. Nothing in this conversation is user input
/// to the relay, so its 120 s inactivity watch bounds the whole of it:
/// `pam_fprintd`'s three default scans fit inside.
const FINGERPRINT_POLICY: Policy = Policy {
    backend_phase: Duration::from_secs(60),
    total: Duration::from_secs(300),
};

/// Web login's policy. SSSD asks the identity provider before it offers the
/// login and again after Done, so a backend phase gets the longest bound.
const WEB_LOGIN_POLICY: Policy = Policy {
    backend_phase: Duration::from_secs(120),
    total: Duration::from_secs(900),
};

/// Failed fingerprint conversations admitted per lock epoch.
/// `pam_fprintd`'s `max-tries` bounds the scans of one conversation; this
/// bounds how often the shell may start another one, so a lock offers at
/// most this many times `max-tries` rejected scans before fingerprint is
/// unavailable until the next lock. A conversation counts when PAM
/// reported a rejected scan (an error message) or refused it.
const FINGERPRINT_FAILURES_PER_LOCK: u32 = 3;

/// The PAM batch being answered, one question at a time.
struct Batch {
    binding: Binding,
    sequence: u32,
    messages: Vec<Message>,
    /// GDM's choice list, whose prompt is the batch's one message: only the
    /// key of one of these (key, label) pairs answers it.
    choices: Option<Vec<(String, String)>>,
    response: Option<ResponseHandle>,
    answers: Vec<Answer>,
    /// The wire sequence of the question waiting for the shell's answer.
    asked: Option<u32>,
}

impl Batch {
    /// Take the shell's answer to the outstanding question `sequence`.
    /// Anything else (a stale sequence, a key the list did not offer) is
    /// wiped and dropped, and the question stays.
    fn take_answer(&mut self, sequence: u32, answer: AnswerText) -> bool {
        if self.asked != Some(sequence)
            || self
                .choices
                .as_ref()
                .is_some_and(|choices| !choices.iter().any(|(key, _)| key == answer.as_str()))
        {
            return false;
        }
        let index = self.messages[self.answers.len()].index;
        self.answers.push(Answer {
            index,
            text: Some(answer),
        });
        self.asked = None;
        true
    }
}

/// A PAM conversation relayed question by question: the password service
/// or the smart-card service (the same relay on its own PAM service).
struct PasswordConversation {
    /// [`AuthService::Password`], [`AuthService::Smartcard`] or, added on
    /// this computer, [`AuthService::Passkey`].
    service: AuthService,
    attempt: Attempt,
    origin: Origin,
    binding: Binding,
    ticket: ConversationTicket,
    source: Option<calloop::RegistrationToken>,
    batch: Option<Batch>,
    /// Questions asked so far: the wire `Query` sequence.
    queries: u32,
    canceled: bool,
}

impl PasswordConversation {
    fn cancel(&mut self) {
        self.canceled = true;
        // Dropping an unsubmitted response handle cancels the relay too.
        self.batch = None;
        self.ticket.cancel();
    }
}

/// What the fingerprint service's start found off the loop: the
/// login-screen setting, then fprintd's reader, prints and scan type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probe {
    /// `enable-fingerprint-authentication` is off.
    Disabled,
    /// No fprintd, reader or enrolled print: GDM's service-unavailable
    /// (`pam_fprintd` returns `PAM_AUTHINFO_UNAVAIL` without prints).
    NotOffered,
    /// Run `pam_fprintd`; `swipe` picks GNOME's hint.
    Offered { swipe: bool },
}

enum FingerprintStage {
    /// The probe worker; joined before anything else happens.
    Probe(Option<std::thread::JoinHandle<Probe>>),
    /// `pam_fprintd`'s conversation in the private helper.
    Pam {
        binding: Binding,
        ticket: ConversationTicket,
        source: Option<calloop::RegistrationToken>,
        swipe: bool,
    },
}

struct FingerprintConversation {
    attempt: Attempt,
    origin: Origin,
    stage: FingerprintStage,
    /// PAM reported a rejected scan (an error message): the conversation
    /// counts against [`FINGERPRINT_FAILURES_PER_LOCK`] however it ends.
    rejected: bool,
    canceled: bool,
}

impl FingerprintConversation {
    fn cancel(&mut self) {
        self.canceled = true;
        if let FingerprintStage::Pam { ticket, .. } = &mut self.stage {
            ticket.cancel();
        }
    }
}

/// SSSD's request on the lock screen: the terms of each mechanism it offers,
/// and the one response that answers any of them.
struct WebOffer {
    binding: Binding,
    /// The relay's sequence.
    sequence: u32,
    /// The wire sequence Done must name; `None` once expired, or when no web
    /// login was offered.
    asked: Option<u32>,
    expires: Option<Instant>,
    /// The wire sequence a passkey's PIN must name, while its key is in. The
    /// web login's time does not end it, nor the certificates.
    pin_asked: Option<u32>,
    /// The smart card's certificates: each one's wire sequence, and whether
    /// its reader's keypad takes the PIN.
    certificates: Vec<(u32, bool)>,
    /// Kept until Done: dropping it would cancel the conversation, and with
    /// it every other one on GDM's channel.
    response: Option<ResponseHandle>,
}

impl WebOffer {
    /// Whether `answer` is Done for this offer: its own sequence, no text,
    /// and in time.
    fn takes(&self, sequence: u32, answer: &AnswerText, now: Instant) -> bool {
        self.asked == Some(sequence) && answer.as_str().is_empty() && !self.expired(now)
    }

    fn expired(&self, now: Instant) -> bool {
        self.expires.is_some_and(|expires| now >= expires)
    }

    /// Which mechanism `answer` of `service` answers, and with what; `None`
    /// (and the answer wiped) unless it names one offered here and fits it.
    fn accept(
        &self,
        service: AuthService,
        sequence: u32,
        answer: AnswerText,
        now: Instant,
    ) -> Option<Offered> {
        match service {
            AuthService::WebLogin => self
                .takes(sequence, &answer, now)
                .then_some(Offered::WebLogin),
            AuthService::Passkey => {
                takes_pin(self.pin_asked, sequence, &answer).then_some(Offered::Passkey(answer))
            }
            AuthService::SssdSmartcard => {
                let certificate = self.certificates.iter().position(|(s, _)| *s == sequence)?;
                // Nothing typed is an answer only where the reader takes the
                // PIN, and the only one there.
                let (_, uses_keypad) = self.certificates[certificate];
                (answer.as_str().is_empty() == uses_keypad).then_some(Offered::Smartcard {
                    certificate,
                    pin: answer,
                })
            }
            _ => None,
        }
    }
}

/// Web login's conversation, beside the password's.
struct WebLoginConversation {
    attempt: Attempt,
    origin: Origin,
    binding: Binding,
    ticket: ConversationTicket,
    source: Option<calloop::RegistrationToken>,
    offer: Option<WebOffer>,
    /// The last wire sequence used: each certificate of a smart card takes one
    /// of its own, and no later offer uses it again.
    offers: u32,
    /// Done went to GDM: a failure from now on is the user's to know.
    answered: bool,
    /// The shell was told there is no web login, or none any more.
    withdrawn: bool,
    canceled: bool,
}

impl WebLoginConversation {
    fn cancel(&mut self) {
        self.canceled = true;
        self.offer = None;
        self.ticket.cancel();
    }
}

/// Whether `answer` is a passkey's PIN for the offer that asks for one as
/// `asked`: its own sequence, and not empty.
fn takes_pin(asked: Option<u32>, sequence: u32, answer: &AnswerText) -> bool {
    asked == Some(sequence) && !answer.as_str().is_empty()
}

/// A smart card's certificates as the shell gets them, each with the wire
/// sequence after the `last` one used, so an answer names one certificate of
/// one offer.
fn number_certificates(
    last: &mut u32,
    certificates: Vec<crate::pam_conversation::Certificate>,
) -> Vec<SmartcardCertificate> {
    certificates
        .into_iter()
        .map(|certificate| {
            *last = last.saturating_add(1);
            SmartcardCertificate {
                sequence: *last,
                title: certificate.title,
                subtitle: certificate.subtitle,
                pin_prompt: certificate.pin_prompt,
                uses_keypad: certificate.uses_keypad,
            }
        })
        .collect()
}

/// A verified success waiting for the common Slot to be free.
#[derive(Clone, Copy)]
struct Winner {
    origin: Origin,
    service: AuthService,
    epoch: u64,
}

/// The runtime's conversation state.
#[derive(Default)]
pub(super) struct Conversations {
    password: Option<PasswordConversation>,
    fingerprint: Option<FingerprintConversation>,
    fingerprint_slot: Slot,
    /// A fingerprint helper did not retire: the service stays refused.
    fingerprint_quarantined: bool,
    /// Failed fingerprint conversations: (lock epoch, count).
    fingerprint_failures: (u64, u32),
    web_login: Option<WebLoginConversation>,
    web_login_slot: Slot,
    /// A web login attempt did not retire: the service stays refused.
    web_login_quarantined: bool,
    winner: Option<Winner>,
}

impl Conversations {
    /// Proof diagnostics only: which conversations still own an attempt.
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({
            "password": self.password.is_some(),
            "fingerprint": self.fingerprint.is_some(),
            "fingerprint_slot": self.fingerprint_slot.active(),
            "fingerprint_failures": self.fingerprint_failures.1,
            "web_login": self.web_login.is_some(),
            "winner": self.winner.is_some(),
        })
    }

    /// The common Slot attempt the password conversation owns, if any.
    pub(super) fn password_attempt(&self) -> Option<Attempt> {
        self.password
            .as_ref()
            .map(|conversation| conversation.attempt)
    }

    /// The earliest idle/total deadline of a running PAM conversation.
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        let password = self
            .password
            .as_ref()
            .and_then(|conversation| conversation.ticket.next_deadline());
        let fingerprint =
            self.fingerprint
                .as_ref()
                .and_then(|conversation| match &conversation.stage {
                    FingerprintStage::Pam { ticket, .. } => ticket.next_deadline(),
                    FingerprintStage::Probe(_) => None,
                });
        let web_login = self.web_login.as_ref().and_then(|conversation| {
            let expires = conversation
                .offer
                .as_ref()
                .filter(|offer| offer.asked.is_some())
                .and_then(|offer| offer.expires);
            conversation
                .ticket
                .next_deadline()
                .into_iter()
                .chain(expires)
                .min()
        });
        password
            .into_iter()
            .chain(fingerprint)
            .chain(web_login)
            .min()
    }

    /// Whether this lock epoch used up its failed fingerprint conversations.
    fn fingerprint_exhausted(&self, epoch: u64) -> bool {
        let (counted, failures) = self.fingerprint_failures;
        counted == epoch && failures >= FINGERPRINT_FAILURES_PER_LOCK
    }

    fn note_fingerprint_failure(&mut self, epoch: u64) {
        let (counted, failures) = self.fingerprint_failures;
        self.fingerprint_failures = if counted == epoch {
            (epoch, failures.saturating_add(1))
        } else {
            (epoch, 1)
        };
    }

    /// Real seat input reached the lock surface: GNOME's unlock dialog
    /// idle watch restarts on any input, so the relay's inactivity watch
    /// does too while a question is outstanding.
    pub(super) fn note_user_input(&mut self) {
        if let Some(offer) = self
            .web_login
            .as_mut()
            .and_then(|conversation| conversation.offer.as_mut())
        {
            let (binding, sequence) = (offer.binding, offer.sequence);
            if let Some(response) = offer.response.as_mut() {
                let _ = response.note_user_input(binding, sequence);
            }
        }
        let Some(batch) = self
            .password
            .as_mut()
            .filter(|conversation| !conversation.canceled)
            .and_then(|conversation| conversation.batch.as_mut())
            .filter(|batch| batch.asked.is_some())
        else {
            return;
        };
        let (binding, sequence) = (batch.binding, batch.sequence);
        if let Some(response) = batch.response.as_mut() {
            let _ = response.note_user_input(binding, sequence);
        }
    }
}

fn service_name(service: AuthService) -> &'static str {
    match service {
        AuthService::Password => "password",
        AuthService::Fingerprint => "fingerprint",
        AuthService::Smartcard => "smartcard",
        AuthService::WebLogin => "web-login",
        AuthService::Passkey => "passkey",
        AuthService::SssdSmartcard => "sssd-smartcard",
    }
}

/// The fingerprint service's start, off the loop: GNOME's
/// `enable-fingerprint-authentication` first (`authServicesLegacy.js`
/// offers `gdm-fingerprint` only when it is set; the compositor enforces
/// it as well, the shell's choice is not trusted), then fprintd's reader,
/// the user's prints and the scan type for GNOME's hint.
fn probe_fingerprint(user: &str) -> Probe {
    if !fingerprint_enabled() {
        return Probe::Disabled;
    }
    match crate::fprintd::Fprintd::connect().map(|client| client.capability(user)) {
        Some(capability) if capability.offered() => Probe::Offered {
            swipe: capability.swipe,
        },
        _ => Probe::NotOffered,
    }
}

/// `org.gnome.login-screen enable-fingerprint-authentication`, read
/// afresh for each conversation. Without GDM's schema (or the key)
/// fingerprint stays on, the key's default, as in the shell; a read that
/// cannot run refuses.
fn fingerprint_enabled() -> bool {
    login_screen_enabled(FINGERPRINT_KEY)
}

/// `org.gnome.login-screen enable-smartcard-authentication`, read afresh
/// for each conversation (and each request of SSSD's that offers its smart
/// card), with the same defaults as the fingerprint key.
pub(crate) fn smartcard_enabled() -> bool {
    login_screen_enabled(SMARTCARD_KEY)
}

/// Whether the session's user added a passkey on this computer, read afresh
/// for each prompt.
fn passkey_offered() -> bool {
    crate::unlock::session_user().is_some_and(|user| tuna_login_passkeys::offered(&user))
}

/// `org.gnome.login-screen enable-switchable-authentication`, read afresh
/// for each channel and each web login. Without GDM's schema (or the key,
/// in an older GDM) there is no such service, so it is off.
pub(crate) fn switchable_enabled() -> bool {
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(LOGIN_SCREEN_SCHEMA, true))
        .is_some_and(|schema| schema.has_key(SWITCHABLE_KEY))
        && login_screen_enabled(SWITCHABLE_KEY)
}

fn login_screen_enabled(key: &'static str) -> bool {
    use gio::prelude::*;
    let context = gio::glib::MainContext::new();
    context
        .with_thread_default(|| {
            let Some(schema) = gio::SettingsSchemaSource::default()
                .and_then(|source| source.lookup(LOGIN_SCREEN_SCHEMA, true))
            else {
                return true;
            };
            if !schema.has_key(key) || schema.key(key).value_type().as_str() != "b" {
                return true;
            }
            gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None).boolean(key)
        })
        .unwrap_or(false)
}

impl Runtime {
    fn trace_conversation(
        &self,
        event: &str,
        service: AuthService,
        origin: Origin,
        extra: serde_json::Value,
    ) {
        if std::env::var_os("TUNA_LOCK_TRACE").is_none() {
            return;
        }
        let mut doc = serde_json::json!({
            "event": event,
            "service": service_name(service),
            "request": origin.request,
            "connection": origin.connection,
            "epoch": self.unlock_generation.load(Ordering::Acquire),
            "locked": self.is_locked(),
        });
        if let (Some(doc), serde_json::Value::Object(extra)) = (doc.as_object_mut(), extra) {
            doc.extend(extra);
        }
        // In one piece: the shell writes to the same log.
        let line = format!("tuna-compositor: lock conversation {doc}\n");
        let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
    }

    /// Relay one step; a lost origin cancels that conversation.
    fn send_auth(&mut self, origin: Origin, service: AuthService, event: AuthEvent) -> bool {
        let name = match &event {
            AuthEvent::Info { .. } => "info",
            AuthEvent::Problem { .. } => "problem",
            AuthEvent::Query { .. } => "query",
            AuthEvent::ChoiceQuery { .. } => "choices",
            AuthEvent::FingerprintScan { .. } => "scan",
            AuthEvent::Unavailable => "unavailable",
            AuthEvent::WebLogin { .. }
            | AuthEvent::Passkey { .. }
            | AuthEvent::SssdSmartcard { .. } => "offer",
        };
        let detail = match &event {
            AuthEvent::Query {
                sequence, secret, ..
            } => serde_json::json!({ "sequence": sequence, "secret": secret }),
            AuthEvent::ChoiceQuery {
                sequence, choices, ..
            } => serde_json::json!({ "sequence": sequence, "count": choices.len() }),
            AuthEvent::FingerprintScan { swipe } => serde_json::json!({ "swipe": swipe }),
            // Never its URL or code.
            AuthEvent::WebLogin { sequence, .. } => serde_json::json!({ "sequence": sequence }),
            AuthEvent::Passkey {
                sequence,
                key_connected,
                ..
            } => serde_json::json!({ "sequence": sequence, "key_connected": key_connected }),
            // Never whose they are.
            AuthEvent::SssdSmartcard { certificates } => {
                serde_json::json!({ "count": certificates.len() })
            }
            _ => serde_json::json!({}),
        };
        let sent = self.control.send_auth_event(origin, service, event);
        let mut detail = detail;
        detail["sent"] = serde_json::Value::Bool(sent);
        self.trace_conversation(name, service, origin, detail);
        sent
    }

    /// Refuse a conversation that cannot start: GDM's service-unavailable,
    /// then its denied result.
    fn refuse_verification(&mut self, origin: Origin, service: AuthService) {
        self.send_auth(origin, service, AuthEvent::Unavailable);
        self.control.finish_unlock(origin, false);
    }

    /// The shell's `BeginVerification` for `service`.
    pub(super) fn begin_verification(&mut self, origin: Origin, service: AuthService) {
        self.trace_conversation("begin", service, origin, serde_json::json!({}));
        if !self.is_locked() || self.auth.winner.is_some() {
            self.control.finish_unlock(origin, false);
            return;
        }
        match service {
            AuthService::Password => {
                // A prompt opens with the password: say now whether the user
                // has another way in.
                self.control.set_local_passkey(passkey_offered());
                self.begin_password(origin, AuthService::Password);
            }
            AuthService::Passkey => {
                // Only a passkey added on this computer is begun. PAM decides
                // who unlocks; this only spares a service that cannot.
                if passkey_offered() {
                    self.begin_password(origin, AuthService::Passkey);
                } else {
                    self.refuse_verification(origin, AuthService::Passkey);
                }
            }
            AuthService::Smartcard => {
                // GNOME offers gdm-smartcard only when the setting is on;
                // the compositor enforces it, the shell's choice is not
                // trusted.
                if !smartcard_enabled() {
                    self.refuse_verification(origin, AuthService::Smartcard);
                } else {
                    self.begin_password(origin, AuthService::Smartcard);
                }
            }
            AuthService::Fingerprint => self.begin_fingerprint(origin),
            AuthService::WebLogin => self.begin_web_login(origin),
            // Web login's conversation offers it; the hub refuses it before.
            AuthService::SssdSmartcard => self.control.finish_unlock(origin, false),
        }
    }

    /// Start web login beside the password. Whether it is available (the
    /// setting, a GDM channel, a mechanism of SSSD's) is found off the loop
    /// by its backend ([`crate::gdm_reauth`]), which refuses otherwise.
    fn begin_web_login(&mut self, origin: Origin) {
        const SERVICE: AuthService = AuthService::WebLogin;
        if self.auth.web_login_quarantined {
            self.refuse_verification(origin, SERVICE);
            return;
        }
        if self.auth.web_login.is_some() {
            self.control.finish_unlock(origin, false);
            return;
        }
        let (Some(user), Some(backend)) = (
            crate::unlock::session_user(),
            crate::pam_backend::Backend::live_web_login(),
        ) else {
            self.refuse_verification(origin, SERVICE);
            return;
        };
        let epoch = self.unlock_generation.load(Ordering::Acquire);
        let Some(attempt) =
            self.auth
                .web_login_slot
                .begin_method(Some(origin), epoch, MethodKind::PamConversation)
        else {
            self.control.finish_unlock(origin, false);
            return;
        };
        let binding = Binding {
            origin,
            attempt: attempt.serial,
            epoch,
        };
        match backend.begin_conversation(
            crate::gdm_reauth::WEB_LOGIN_SERVICE.to_owned(),
            user,
            binding,
            WEB_LOGIN_POLICY,
            crate::pam_cancel::Cancellation::default(),
        ) {
            Ok(mut ticket) => {
                let source = ticket.take_notice_source().and_then(|ping| {
                    self.loop_handle
                        .insert_source(ping, |_, _, _: &mut Runtime| {})
                        .ok()
                });
                self.auth.web_login = Some(WebLoginConversation {
                    attempt,
                    origin,
                    binding,
                    ticket,
                    source,
                    offer: None,
                    offers: 0,
                    answered: false,
                    withdrawn: false,
                    canceled: false,
                });
            }
            Err(result) => {
                if !self.auth.web_login_slot.retire_pam_method(
                    attempt,
                    MethodKind::PamConversation,
                    result,
                ) {
                    self.auth.web_login_quarantined = true;
                }
                self.refuse_verification(origin, SERVICE);
            }
        }
    }

    fn begin_password(&mut self, origin: Origin, service: AuthService) {
        // A quarantined helper is a permanent refusal: the shell falls back
        // to the single-password `Unlock` path.
        if self.unlock_quarantined.is_some() {
            self.refuse_verification(origin, service);
            return;
        }
        // A previous helper still retiring is transient: a plain denial the
        // shell retries, never `Unavailable` (which would end the service).
        if self.auth.password.is_some() || self.unlock_worker.is_some() {
            self.control.finish_unlock(origin, false);
            return;
        }
        let (Some(user), Some(backend)) = (
            crate::unlock::session_user(),
            match service {
                // Its own owner: GDM runs the card on `gdm-smartcard`, never
                // on the password's service.
                AuthService::Smartcard => crate::pam_backend::Backend::live_smartcard(),
                AuthService::Passkey => crate::pam_backend::Backend::live_passkey(),
                _ => crate::pam_backend::Backend::live(),
            },
        ) else {
            self.refuse_verification(origin, service);
            return;
        };
        self.unlock_slot.note_lock(&self.unlock_generation);
        let epoch = self.unlock_generation.load(Ordering::Acquire);
        let Some(attempt) =
            self.unlock_slot
                .begin_method(Some(origin), epoch, MethodKind::PamConversation)
        else {
            self.refuse_verification(origin, service);
            return;
        };
        let binding = Binding {
            origin,
            attempt: attempt.serial,
            epoch,
        };
        let pam_service = match service {
            AuthService::Smartcard => crate::pam::smartcard_service(),
            AuthService::Passkey => crate::gdm_reauth::PASSKEY_SERVICE.to_owned(),
            _ => crate::pam::service(),
        };
        let cancel = crate::pam_cancel::Cancellation::default();
        match backend.begin_conversation(pam_service, user, binding, POLICY, cancel) {
            Ok(mut ticket) => {
                // The owned notice only wakes the loop; the tick reads the queues.
                let source = ticket.take_notice_source().and_then(|ping| {
                    self.loop_handle
                        .insert_source(ping, |_, _, _: &mut Runtime| {})
                        .ok()
                });
                self.auth.password = Some(PasswordConversation {
                    service,
                    attempt,
                    origin,
                    binding,
                    ticket,
                    source,
                    batch: None,
                    queries: 0,
                    canceled: false,
                });
            }
            Err(result) => {
                if result.may_retire() {
                    self.unlock_slot.retire_pam_method(
                        attempt,
                        MethodKind::PamConversation,
                        result,
                    );
                } else {
                    self.unlock_quarantined = Some(attempt);
                }
                self.refuse_verification(origin, service);
            }
        }
    }

    fn begin_fingerprint(&mut self, origin: Origin) {
        let epoch = self.unlock_generation.load(Ordering::Acquire);
        // Permanent refusals: pinned off, a helper that never retired, or
        // this lock's failed conversations used up.
        if crate::fprintd::Fprintd::disabled_by_env()
            || self.auth.fingerprint_quarantined
            || self.auth.fingerprint_exhausted(epoch)
        {
            self.refuse_verification(origin, AuthService::Fingerprint);
            return;
        }
        if self.auth.fingerprint.is_some() {
            self.control.finish_unlock(origin, false);
            return;
        }
        let Some(user) = crate::unlock::session_user() else {
            self.refuse_verification(origin, AuthService::Fingerprint);
            return;
        };
        let Some(attempt) =
            self.auth
                .fingerprint_slot
                .begin_method(Some(origin), epoch, MethodKind::Fingerprint)
        else {
            self.control.finish_unlock(origin, false);
            return;
        };
        let completion = self.wake.completion();
        let worker = std::thread::Builder::new()
            .name("tuna-fingerprint".into())
            .spawn(move || {
                let _completion = completion;
                probe_fingerprint(&user)
            });
        match worker {
            Ok(worker) => {
                self.auth.fingerprint = Some(FingerprintConversation {
                    attempt,
                    origin,
                    stage: FingerprintStage::Probe(Some(worker)),
                    rejected: false,
                    canceled: false,
                });
            }
            Err(_) => {
                // Nothing ran: the attempt retires on the spot.
                self.auth.fingerprint_slot.retire_pam_method(
                    attempt,
                    MethodKind::Fingerprint,
                    Verification::RejectedBeforeSpawn,
                );
                self.refuse_verification(origin, AuthService::Fingerprint);
            }
        }
    }

    /// The probe offered fingerprint: start `pam_fprintd`'s conversation
    /// on the fingerprint helper owner, or end the attempt refused.
    fn start_fingerprint_pam(&mut self, swipe: bool) {
        let conversation = self.auth.fingerprint.as_ref().expect("checked");
        let (attempt, origin) = (conversation.attempt, conversation.origin);
        let (Some(user), Some(backend)) = (
            crate::unlock::session_user(),
            crate::pam_backend::Backend::live_fingerprint(),
        ) else {
            return self.end_unstarted_fingerprint(Verification::RejectedBeforeSpawn, true);
        };
        let binding = Binding {
            origin,
            attempt: attempt.serial,
            epoch: attempt.epoch,
        };
        let cancel = crate::pam_cancel::Cancellation::default();
        match backend.begin_conversation(
            crate::pam::fingerprint_service(),
            user,
            binding,
            FINGERPRINT_POLICY,
            cancel,
        ) {
            Ok(mut ticket) => {
                let source = ticket.take_notice_source().and_then(|ping| {
                    self.loop_handle
                        .insert_source(ping, |_, _, _: &mut Runtime| {})
                        .ok()
                });
                self.auth.fingerprint.as_mut().expect("checked").stage = FingerprintStage::Pam {
                    binding,
                    ticket,
                    source,
                    swipe,
                };
            }
            Err(result) => self.end_unstarted_fingerprint(result, true),
        }
    }

    /// End a fingerprint conversation whose helper never ran: retire its
    /// attempt (or quarantine the service when the start cannot prove
    /// that), then answer the begin, as unavailable when `refuse`.
    fn end_unstarted_fingerprint(&mut self, result: Verification, refuse: bool) {
        let conversation = self.auth.fingerprint.take().expect("checked");
        if !self.auth.fingerprint_slot.retire_pam_method(
            conversation.attempt,
            MethodKind::Fingerprint,
            result,
        ) {
            self.auth.fingerprint_quarantined = true;
        }
        self.trace_conversation(
            "retired",
            AuthService::Fingerprint,
            conversation.origin,
            serde_json::json!({
                "retired": result.may_retire(),
                "authenticated": false,
                "canceled": conversation.canceled,
                "started": false,
            }),
        );
        let live = self.control.origin_pending_live(conversation.origin);
        if refuse && live && !conversation.canceled {
            self.send_auth(
                conversation.origin,
                AuthService::Fingerprint,
                AuthEvent::Unavailable,
            );
        }
        self.control.finish_unlock(conversation.origin, false);
    }

    /// The shell's answer to the outstanding question `sequence`. Any
    /// other answer is wiped and dropped.
    pub(super) fn answer_query(
        &mut self,
        connection: u64,
        service: AuthService,
        sequence: u32,
        answer: Secret,
    ) {
        let answer = AnswerText::new(answer.into_text());
        // A passkey's PIN is for the one added on this computer while that is
        // what runs, else for SSSD's offer.
        let added = service == AuthService::Passkey
            && self
                .auth
                .password
                .as_ref()
                .is_some_and(|conversation| conversation.service == AuthService::Passkey);
        if !added
            && matches!(
                service,
                AuthService::WebLogin | AuthService::Passkey | AuthService::SssdSmartcard
            )
        {
            return self.answer_web_login(connection, service, sequence, answer);
        }
        let Some(conversation) = self.auth.password.as_mut().filter(|conversation| {
            service == conversation.service
                && !conversation.canceled
                && conversation.origin.connection == connection
        }) else {
            return;
        };
        let Some(batch) = conversation.batch.as_mut() else {
            return;
        };
        if !batch.take_answer(sequence, answer) {
            return;
        }
        if batch.answers.len() < batch.messages.len() {
            // An answered question inside a longer batch is user input: it
            // restarts the relay's inactivity watch for the next question.
            let (binding, sequence) = (batch.binding, batch.sequence);
            if let Some(response) = batch.response.as_mut() {
                let _ = response.note_user_input(binding, sequence);
            }
        }
        let origin = conversation.origin;
        self.trace_conversation(
            "answer",
            service,
            origin,
            serde_json::json!({ "sequence": sequence }),
        );
    }

    /// The shell's Done for the web login offer `sequence`, or the PIN for the
    /// passkey or the smart card's certificate offered with it; any one uses up
    /// all. It only tells GDM to look: GDM's `VerificationComplete` alone
    /// unlocks.
    fn answer_web_login(
        &mut self,
        connection: u64,
        service: AuthService,
        sequence: u32,
        answer: AnswerText,
    ) {
        let Some(conversation) = self.auth.web_login.as_mut().filter(|conversation| {
            !conversation.canceled && conversation.origin.connection == connection
        }) else {
            return;
        };
        let origin = conversation.origin;
        let Some(offered) = conversation
            .offer
            .as_ref()
            .and_then(|offer| offer.accept(service, sequence, answer, Instant::now()))
        else {
            return;
        };
        let offer = conversation.offer.take().expect("checked");
        conversation.answered = true;
        let submitted = offer.response.is_some_and(|response| {
            response
                .submit_offered(offer.binding, offer.sequence, offered)
                .is_ok()
        });
        self.trace_conversation(
            "answer",
            service,
            origin,
            serde_json::json!({ "sequence": sequence, "submitted": submitted }),
        );
    }

    /// The shell's `CancelVerification`: stop every conversation it owns.
    /// Each result follows once that conversation has retired.
    pub(super) fn cancel_verification(&mut self, connection: u64) {
        if let Some(conversation) = self
            .auth
            .password
            .as_mut()
            .filter(|conversation| conversation.origin.connection == connection)
        {
            conversation.cancel();
        }
        if let Some(conversation) = self
            .auth
            .fingerprint
            .as_mut()
            .filter(|conversation| conversation.origin.connection == connection)
        {
            conversation.cancel();
        }
        if let Some(conversation) = self
            .auth
            .web_login
            .as_mut()
            .filter(|conversation| conversation.origin.connection == connection)
        {
            conversation.cancel();
        }
    }

    /// The lock ended without a verification (logind `Unlock`): every
    /// conversation is cancelled like the single-password attempt it
    /// strands; their helpers still retire before the Slot is free, and a
    /// pending winner of the ended lock fails the epoch check and grants
    /// nothing.
    #[cfg(feature = "drm")]
    pub(super) fn cancel_all_conversations(&mut self) {
        if let Some(conversation) = self.auth.password.as_mut() {
            conversation.cancel();
        }
        if let Some(conversation) = self.auth.fingerprint.as_mut() {
            conversation.cancel();
        }
        if let Some(conversation) = self.auth.web_login.as_mut() {
            conversation.cancel();
        }
    }

    /// Whether `attempt` may still show prompts and apply a result: the
    /// session is locked in the same epoch and its origin is live.
    fn conversation_live(&self, attempt: Attempt, origin: Origin) -> bool {
        self.is_locked()
            && self.unlock_generation.load(Ordering::Acquire) == attempt.epoch
            && self.control.origin_pending_live(origin)
    }

    /// Advance every conversation. Runs in the tick after control EOF,
    /// lock gates and shell identity are current, like the password
    /// worker's completion.
    pub(super) fn poll_conversations(&mut self) {
        self.poll_password();
        self.poll_fingerprint();
        self.poll_web_login();
        self.grant_winner();
    }

    fn poll_password(&mut self) {
        let Some(conversation) = self.auth.password.as_ref() else {
            return;
        };
        let (attempt, origin, service) = (
            conversation.attempt,
            conversation.origin,
            conversation.service,
        );
        if !conversation.canceled && !self.conversation_live(attempt, origin) {
            self.auth.password.as_mut().expect("checked").cancel();
        }
        // Questions and messages, one question at a time.
        let mut events = Vec::new();
        {
            let conversation = self.auth.password.as_mut().expect("checked");
            if !conversation.canceled {
                if conversation.batch.is_none() {
                    match conversation.ticket.try_challenge() {
                        Ok(challenge) if challenge.binding == conversation.binding => {
                            conversation.batch = Some(Batch {
                                binding: challenge.binding,
                                sequence: challenge.sequence,
                                messages: challenge.messages,
                                choices: challenge.choices,
                                response: Some(challenge.response),
                                answers: Vec::new(),
                                asked: None,
                            });
                        }
                        // A challenge for another binding: never shown.
                        Ok(_) => conversation.cancel(),
                        Err(_) => {}
                    }
                }
                if let Some(batch) = conversation.batch.as_mut() {
                    while batch.asked.is_none() && batch.answers.len() < batch.messages.len() {
                        let message = &batch.messages[batch.answers.len()];
                        match message.style {
                            Style::Info | Style::Error => {
                                if !message.text.is_empty() {
                                    events.push(if message.style == Style::Info {
                                        AuthEvent::Info {
                                            text: message.text.clone(),
                                        }
                                    } else {
                                        AuthEvent::Problem {
                                            text: message.text.clone(),
                                        }
                                    });
                                }
                                batch.answers.push(Answer {
                                    index: message.index,
                                    text: None,
                                });
                            }
                            Style::Visible | Style::Secret => {
                                conversation.queries = conversation.queries.saturating_add(1);
                                batch.asked = Some(conversation.queries);
                                events.push(match &batch.choices {
                                    Some(choices) => AuthEvent::ChoiceQuery {
                                        sequence: conversation.queries,
                                        prompt: message.text.clone(),
                                        choices: choices.clone(),
                                    },
                                    None => AuthEvent::Query {
                                        sequence: conversation.queries,
                                        question: message.text.clone(),
                                        secret: message.style == Style::Secret,
                                    },
                                });
                            }
                        }
                    }
                    if batch.answers.len() == batch.messages.len() {
                        let batch = conversation.batch.take().expect("checked");
                        let submitted = batch.response.is_some_and(|response| {
                            response
                                .submit(batch.binding, batch.sequence, batch.answers)
                                .is_ok()
                        });
                        if !submitted {
                            conversation.cancel();
                        }
                    }
                }
            }
        }
        for event in events {
            // Recheck before every prompt: never show a stale question.
            if !self.conversation_live(attempt, origin) || !self.send_auth(origin, service, event) {
                if let Some(conversation) = self.auth.password.as_mut() {
                    conversation.cancel();
                }
                break;
            }
        }
        // The result: only an actual retirement frees the common Slot.
        let conversation = self.auth.password.as_mut().expect("checked");
        let Some(result) = conversation.ticket.try_outcome() else {
            return;
        };
        let refusal = conversation.ticket.refusal();
        let conversation = self.auth.password.take().expect("checked");
        if let Some(source) = conversation.source {
            self.loop_handle.remove(source);
        }
        let live = self.control.origin_pending_live(origin);
        if !result.may_retire() {
            // A helper that did not retire keeps the Slot quarantined.
            self.unlock_quarantined = Some(attempt);
            self.trace_conversation(
                "retired",
                service,
                origin,
                serde_json::json!({ "retired": false }),
            );
            self.control.finish_unlock(origin, false);
            return;
        }
        let completion_live =
            self.unlock_slot
                .completion_live(attempt, &self.unlock_generation, live);
        let retired =
            self.unlock_slot
                .retire_pam_method(attempt, MethodKind::PamConversation, result);
        let authenticated = retired
            && result.authenticated()
            && completion_live
            && !conversation.canceled
            && self.auth.winner.is_none();
        self.trace_conversation(
            "retired",
            service,
            origin,
            serde_json::json!({
                "retired": retired,
                "authenticated": authenticated,
                "canceled": conversation.canceled,
            }),
        );
        if authenticated {
            self.auth.winner = Some(Winner {
                origin,
                service,
                epoch: attempt.epoch,
            });
            return;
        }
        // The same owned-retirement receipt the single-password worker
        // writes (`Runtime::finish_unlock`), so the VM lanes bind a
        // cancelled conversation helper exactly as they bind that worker.
        if std::env::var_os("TUNA_LOCK_TRACE").is_some() {
            eprintln!(
                "tuna-compositor: lock authentication owned retirement {}",
                serde_json::json!({
                    "pid": std::process::id(), "joined_ok": true,
                    "retired": matches!(result, Verification::Retired { .. }),
                    "authenticated": result.authenticated(), "denied": true,
                    "cancel_requested": conversation.canceled, "reported_ok": false,
                    "applied": false, "attempt_serial": attempt.serial,
                    "attempt_epoch": attempt.epoch,
                    "current_epoch": self.unlock_generation.load(Ordering::Acquire),
                    "origin": { "connection": origin.connection, "request": origin.request },
                    "locked_after": self.is_locked()
                })
            );
        }
        // GDM reports a failed (not cancelled) conversation as a problem.
        if !conversation.canceled && live && matches!(result, Verification::Retired { .. }) {
            let event = match (service, refusal) {
                // No card service, no more tries (a blocked card) or a
                // refusal that never asked (no such PAM service: `other`
                // denies): the shell goes back to the password instead of
                // starting over a service that cannot verify.
                // Nor does a passkey whose key is not plugged in.
                (
                    AuthService::Smartcard | AuthService::Passkey,
                    Some(Refusal::Unavailable | Refusal::MaxTries),
                ) => AuthEvent::Unavailable,
                (AuthService::Smartcard | AuthService::Passkey, Some(Refusal::Expired)) => {
                    AuthEvent::Problem {
                        text: ACCOUNT_EXPIRED.to_owned(),
                    }
                }
                (AuthService::Smartcard | AuthService::Passkey, _) if conversation.queries == 0 => {
                    AuthEvent::Unavailable
                }
                (AuthService::Passkey, _) => AuthEvent::Problem {
                    text: WEB_LOGIN_FAILED.to_owned(),
                },
                (AuthService::Smartcard, _) => AuthEvent::Problem {
                    text: SMARTCARD_FAILED.to_owned(),
                },
                _ => AuthEvent::Problem {
                    text: PASSWORD_FAILED.to_owned(),
                },
            };
            self.send_auth(origin, service, event);
        }
        self.control.finish_unlock(origin, false);
    }

    fn poll_fingerprint(&mut self) {
        let Some((attempt, origin, canceled)) =
            self.auth.fingerprint.as_ref().map(|conversation| {
                (
                    conversation.attempt,
                    conversation.origin,
                    conversation.canceled,
                )
            })
        else {
            return;
        };
        if !canceled && !self.conversation_live(attempt, origin) {
            self.auth.fingerprint.as_mut().expect("checked").cancel();
        }
        let conversation = self.auth.fingerprint.as_mut().expect("checked");
        let FingerprintStage::Probe(worker) = &mut conversation.stage else {
            return self.poll_fingerprint_pam(attempt, origin);
        };
        if !worker
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
        {
            return;
        }
        // A panicked probe is joined too, and offers nothing.
        let probe = worker.take().map_or(Probe::NotOffered, |worker| {
            worker.join().unwrap_or(Probe::NotOffered)
        });
        let canceled = conversation.canceled;
        match probe {
            _ if canceled => {
                self.end_unstarted_fingerprint(Verification::RejectedBeforeSpawn, false);
            }
            Probe::Offered { swipe } => {
                self.start_fingerprint_pam(swipe);
            }
            Probe::Disabled | Probe::NotOffered => {
                self.end_unstarted_fingerprint(Verification::RejectedBeforeSpawn, true);
            }
        }
    }

    /// Relay `pam_fprintd`'s messages the way GNOME's
    /// `authServicesLegacy.js` shows them (an info message is only the cue
    /// for GNOME's own reader hint, an error message is shown), then act
    /// on the retired PAM result.
    fn poll_fingerprint_pam(&mut self, attempt: Attempt, origin: Origin) {
        let mut events = Vec::new();
        {
            let conversation = self.auth.fingerprint.as_mut().expect("checked");
            let mut cancel = false;
            if let FingerprintStage::Pam {
                binding,
                ticket,
                swipe,
                ..
            } = &mut conversation.stage
            {
                if !conversation.canceled {
                    match ticket.try_challenge() {
                        Ok(challenge) if challenge.binding == *binding => {
                            // pam_fprintd only informs; a question has no
                            // place in this conversation and ends it.
                            if challenge.messages.iter().any(|message| {
                                matches!(message.style, Style::Visible | Style::Secret)
                            }) {
                                cancel = true;
                            } else {
                                for message in &challenge.messages {
                                    match message.style {
                                        Style::Info => events
                                            .push(AuthEvent::FingerprintScan { swipe: *swipe }),
                                        Style::Error if !message.text.is_empty() => {
                                            conversation.rejected = true;
                                            events.push(AuthEvent::Problem {
                                                text: message.text.clone(),
                                            });
                                        }
                                        _ => {}
                                    }
                                }
                                let answers = challenge
                                    .messages
                                    .iter()
                                    .map(|message| Answer {
                                        index: message.index,
                                        text: None,
                                    })
                                    .collect();
                                cancel = challenge
                                    .response
                                    .submit(challenge.binding, challenge.sequence, answers)
                                    .is_err();
                            }
                        }
                        // A challenge for another binding: never shown.
                        Ok(_) => cancel = true,
                        Err(_) => {}
                    }
                }
            }
            if cancel {
                events.clear();
                conversation.cancel();
            }
        }
        for event in events {
            // Recheck before every message: never show a stale one.
            if !self.conversation_live(attempt, origin)
                || !self.send_auth(origin, AuthService::Fingerprint, event)
            {
                self.auth.fingerprint.as_mut().expect("checked").cancel();
                break;
            }
        }
        // The result: only an actual retirement frees the fingerprint Slot.
        let conversation = self.auth.fingerprint.as_mut().expect("checked");
        let FingerprintStage::Pam { ticket, .. } = &mut conversation.stage else {
            return;
        };
        let Some(result) = ticket.try_outcome() else {
            return;
        };
        let refusal = ticket.refusal();
        let conversation = self.auth.fingerprint.take().expect("checked");
        if let FingerprintStage::Pam {
            source: Some(source),
            ..
        } = conversation.stage
        {
            self.loop_handle.remove(source);
        }
        let live = self.control.origin_pending_live(origin);
        if !result.may_retire() {
            // A helper that did not retire keeps its attempt: fingerprint
            // stays refused for the life of this compositor.
            self.auth.fingerprint_quarantined = true;
            self.trace_conversation(
                "retired",
                AuthService::Fingerprint,
                origin,
                serde_json::json!({ "retired": false }),
            );
            if live && !conversation.canceled {
                self.send_auth(origin, AuthService::Fingerprint, AuthEvent::Unavailable);
            }
            self.control.finish_unlock(origin, false);
            return;
        }
        let completion_live =
            self.auth
                .fingerprint_slot
                .completion_live(attempt, &self.unlock_generation, live);
        let retired =
            self.auth
                .fingerprint_slot
                .retire_pam_method(attempt, MethodKind::Fingerprint, result);
        let authenticated = retired
            && result.authenticated()
            && completion_live
            && !conversation.canceled
            && self.auth.winner.is_none();
        self.trace_conversation(
            "retired",
            AuthService::Fingerprint,
            origin,
            serde_json::json!({
                "retired": retired,
                "authenticated": authenticated,
                "canceled": conversation.canceled,
                "refusal": refusal.map(|refusal| format!("{refusal:?}")),
            }),
        );
        if authenticated {
            self.auth.winner = Some(Winner {
                origin,
                service: AuthService::Fingerprint,
                epoch: attempt.epoch,
            });
            return;
        }
        if conversation.rejected
            || matches!(
                refusal,
                Some(Refusal::MaxTries | Refusal::Expired | Refusal::Failed)
            )
        {
            self.auth.note_fingerprint_failure(attempt.epoch);
        }
        // GDM 51 (`gdm-session-worker.c`): PAM_MAXTRIES is reported like an
        // unavailable service with the max-tries message (TOO_MANY_RETRIES;
        // GNOME keeps the password prompt and leaves fingerprint off until
        // the next reset); PAM_AUTHINFO_UNAVAIL (a timed-out scan, no
        // prints) is service-unavailable; an account refusal or any other
        // failure is a problem with its friendly message, then the stop.
        if !conversation.canceled && live && self.auth.winner.is_none() {
            let (problem, unavailable) = match refusal {
                Some(Refusal::MaxTries) => (Some(FINGERPRINT_MAX_TRIES), true),
                Some(Refusal::Expired) => (Some(ACCOUNT_EXPIRED), false),
                Some(Refusal::Failed) => (Some(FINGERPRINT_FAILED), false),
                // No PAM result in time (the relay's watch ended it).
                Some(Refusal::Unavailable) | None => (None, true),
            };
            if let Some(text) = problem {
                self.send_auth(
                    origin,
                    AuthService::Fingerprint,
                    AuthEvent::Problem {
                        text: text.to_owned(),
                    },
                );
            }
            if unavailable {
                self.send_auth(origin, AuthService::Fingerprint, AuthEvent::Unavailable);
            }
        }
        self.control.finish_unlock(origin, false);
    }

    /// Relay the offers of web login, the passkey and the smart card and their
    /// messages, withdraw a web login whose time passed, then act on the
    /// retired result.
    fn poll_web_login(&mut self) {
        const SERVICE: AuthService = AuthService::WebLogin;
        let Some(conversation) = self.auth.web_login.as_ref() else {
            return;
        };
        let (attempt, origin) = (conversation.attempt, conversation.origin);
        if !conversation.canceled && !self.conversation_live(attempt, origin) {
            self.auth.web_login.as_mut().expect("checked").cancel();
        }
        let takes_passkey = self.control.takes_passkey(origin);
        let takes_smartcard = self.control.takes_sssd_smartcard(origin);
        let conversation = self.auth.web_login.as_mut().expect("checked");
        let mut events = Vec::new();
        if !conversation.canceled {
            match conversation.ticket.try_challenge() {
                Ok(challenge) if challenge.binding == conversation.binding => {
                    let text = challenge
                        .messages
                        .first()
                        .map(|m| (m.style, m.text.clone()));
                    let offered = challenge.web_login.is_some()
                        || challenge.passkey.is_some()
                        || challenge.smartcard.is_some();
                    match text {
                        Some((_, message)) if offered => {
                            conversation.offers = conversation.offers.saturating_add(1);
                            let sequence = conversation.offers;
                            let web_login = challenge.web_login;
                            // An older shell is told nothing of the passkey
                            // or the smart card.
                            let passkey = challenge.passkey.filter(|_| takes_passkey);
                            let certificates = challenge
                                .smartcard
                                .filter(|_| takes_smartcard)
                                .map(|list| number_certificates(&mut conversation.offers, list));
                            conversation.offer = Some(WebOffer {
                                binding: challenge.binding,
                                sequence: challenge.sequence,
                                asked: web_login.is_some().then_some(sequence),
                                expires: web_login.as_ref().and_then(|offer| offer.expires),
                                pin_asked: passkey
                                    .as_ref()
                                    .is_some_and(|offer| offer.key_connected)
                                    .then_some(sequence),
                                certificates: certificates
                                    .iter()
                                    .flatten()
                                    .map(|cert| (cert.sequence, cert.uses_keypad))
                                    .collect(),
                                response: Some(challenge.response),
                            });
                            conversation.withdrawn = web_login.is_none();
                            // The smart card and the passkey first: the shell
                            // knows with the web login, or that there is none,
                            // that the request is complete.
                            if let Some(certificates) = certificates {
                                events.push((
                                    AuthService::SssdSmartcard,
                                    AuthEvent::SssdSmartcard { certificates },
                                ));
                            }
                            if let Some(offer) = passkey {
                                events.push((
                                    AuthService::Passkey,
                                    AuthEvent::Passkey {
                                        sequence,
                                        key_connected: offer.key_connected,
                                        init_instruction: offer.init_instruction,
                                        pin_prompt: offer.pin_prompt,
                                        pin_attempts: offer.pin_attempts,
                                        touch_instruction: offer.touch_instruction,
                                    },
                                ));
                            }
                            events.push((
                                SERVICE,
                                match web_login {
                                    Some(offer) => AuthEvent::WebLogin {
                                        sequence,
                                        button: offer.button,
                                        message,
                                        url: offer.url,
                                        code: offer.code,
                                    },
                                    None => AuthEvent::Unavailable,
                                },
                            ));
                        }
                        Some((style @ (Style::Info | Style::Error), text)) => {
                            if !text.is_empty() {
                                let event = if style == Style::Info {
                                    AuthEvent::Info { text }
                                } else {
                                    AuthEvent::Problem { text }
                                };
                                events.push((SERVICE, event));
                            }
                            let _ = challenge.response.submit(
                                challenge.binding,
                                challenge.sequence,
                                vec![Answer {
                                    index: 0,
                                    text: None,
                                }],
                            );
                        }
                        // The backend relays no other question.
                        _ => conversation.cancel(),
                    }
                }
                // A challenge for another binding: never shown.
                Ok(_) => conversation.cancel(),
                Err(_) => {}
            }
            let now = Instant::now();
            if let Some(offer) = conversation
                .offer
                .as_mut()
                .filter(|offer| offer.asked.is_some() && offer.expired(now))
            {
                // The conversation stays until the shell's next reset
                // cancels it: ending it here would stop the password too, and
                // a passkey offered with it can still be used.
                offer.asked = None;
                conversation.withdrawn = true;
                events.push((SERVICE, AuthEvent::Unavailable));
            }
        }
        for (service, event) in events {
            // Recheck before every step: never show a stale one.
            if !self.conversation_live(attempt, origin) || !self.send_auth(origin, service, event) {
                if let Some(conversation) = self.auth.web_login.as_mut() {
                    conversation.cancel();
                }
                break;
            }
        }
        // The result: only an actual retirement frees web login's Slot.
        let conversation = self.auth.web_login.as_mut().expect("checked");
        let Some(result) = conversation.ticket.try_outcome() else {
            return;
        };
        let refusal = conversation.ticket.refusal();
        let conversation = self.auth.web_login.take().expect("checked");
        if let Some(source) = conversation.source {
            self.loop_handle.remove(source);
        }
        let live = self.control.origin_pending_live(origin);
        let completion_live =
            self.auth
                .web_login_slot
                .completion_live(attempt, &self.unlock_generation, live);
        let retired = self.auth.web_login_slot.retire_pam_method(
            attempt,
            MethodKind::PamConversation,
            result,
        );
        if !retired {
            self.auth.web_login_quarantined = true;
        }
        let authenticated = retired
            && result.authenticated()
            && completion_live
            && !conversation.canceled
            && self.auth.winner.is_none();
        self.trace_conversation(
            "retired",
            SERVICE,
            origin,
            serde_json::json!({
                "retired": retired,
                "authenticated": authenticated,
                "canceled": conversation.canceled,
            }),
        );
        if authenticated {
            self.auth.winner = Some(Winner {
                origin,
                service: SERVICE,
                epoch: attempt.epoch,
            });
            return;
        }
        if !conversation.canceled && live && self.auth.winner.is_none() {
            // Before Done it is only not there; after it, it failed.
            let event = if !conversation.answered {
                (!conversation.withdrawn).then_some(AuthEvent::Unavailable)
            } else if refusal == Some(Refusal::Expired) {
                Some(AuthEvent::Problem {
                    text: ACCOUNT_EXPIRED.to_owned(),
                })
            } else {
                Some(AuthEvent::Problem {
                    text: WEB_LOGIN_FAILED.to_owned(),
                })
            };
            if let Some(event) = event {
                self.send_auth(origin, SERVICE, event);
            }
        }
        self.control.finish_unlock(origin, false);
    }

    /// Apply a verified success: cancel the other conversations, then grant
    /// once the common Slot is free, through the same epoch CAS as every
    /// other unlock. A stale winner (epoch or origin changed) is denied.
    fn grant_winner(&mut self) {
        let Some(winner) = self.auth.winner else {
            return;
        };
        if !matches!(
            winner.service,
            AuthService::Password | AuthService::Smartcard | AuthService::Passkey
        ) {
            if let Some(conversation) = self.auth.password.as_mut() {
                conversation.cancel();
            }
        }
        if winner.service != AuthService::Fingerprint {
            if let Some(conversation) = self.auth.fingerprint.as_mut() {
                conversation.cancel();
            }
        }
        if winner.service != AuthService::WebLogin {
            if let Some(conversation) = self.auth.web_login.as_mut() {
                conversation.cancel();
            }
        }
        let live = self.control.origin_pending_live(winner.origin)
            && self.unlock_generation.load(Ordering::Acquire) == winner.epoch;
        if live && self.unlock_quarantined.is_none() && self.unlock_slot.active() {
            // The cancelled password helper (or a legacy worker) has not
            // retired yet: grant on a later tick.
            return;
        }
        self.auth.winner = None;
        let grantable = live && self.unlock_quarantined.is_none();
        let limited = grantable && self.unlock_decision() == UnlockDecision::ParentalLimit;
        let applied = grantable && self.apply_verified_unlock(winner.epoch);
        self.trace_conversation(
            "granted",
            winner.service,
            winner.origin,
            serde_json::json!({ "applied": applied }),
        );
        if limited {
            // Not `Unavailable`, which would send the shell to the
            // single-password path.
            self.send_auth(
                winner.origin,
                winner.service,
                AuthEvent::Problem {
                    text: PARENTAL_LIMIT_REACHED.to_owned(),
                },
            );
        }
        self.control.finish_unlock(winner.origin, applied);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(style: Style, choices: Option<Vec<(String, String)>>) -> Batch {
        Batch {
            binding: Binding {
                origin: Origin {
                    connection: 1,
                    request: 1,
                },
                attempt: 1,
                epoch: 1,
            },
            sequence: 1,
            messages: vec![Message {
                index: 0,
                style,
                text: "asked".into(),
            }],
            choices,
            response: None,
            answers: Vec::new(),
            asked: Some(3),
        }
    }

    #[test]
    fn a_web_login_takes_only_done_for_its_own_offer_in_time() {
        let now = Instant::now();
        let offer = |expires| WebOffer {
            binding: batch(Style::Visible, None).binding,
            sequence: 1,
            asked: Some(2),
            expires,
            pin_asked: None,
            certificates: Vec::new(),
            response: None,
        };
        let done = AnswerText::new(String::new());
        let open = offer(Some(now + Duration::from_secs(1)));
        assert!(open.takes(2, &done, now));
        assert!(offer(None).takes(2, &done, now), "no timeout");
        for sequence in [1, 3] {
            assert!(!open.takes(sequence, &done, now), "stale {sequence}");
        }
        assert!(!open.takes(2, &AnswerText::new("x".into()), now));
        assert!(!open.takes(2, &done, now + Duration::from_secs(1)));
        let withdrawn = WebOffer {
            asked: None,
            ..offer(None)
        };
        assert!(!withdrawn.takes(2, &done, now));
    }

    #[test]
    fn a_passkey_takes_only_a_pin_for_its_own_offer() {
        let pin = AnswerText::new("4711".into());
        assert!(takes_pin(Some(2), 2, &pin));
        assert!(!takes_pin(Some(2), 1, &pin), "stale");
        assert!(!takes_pin(None, 2, &pin), "answered, or no key in");
        assert!(!takes_pin(Some(2), 2, &AnswerText::new(String::new())));
    }

    /// One request with all three mechanisms: an answer is read only as its
    /// own service's, and an empty one is Done or a keypad's PIN by what it
    /// names, never by being empty.
    #[test]
    fn an_answer_is_only_for_the_mechanism_and_certificate_it_names() {
        let certificate = |uses_keypad| crate::pam_conversation::Certificate {
            title: "Ada".into(),
            subtitle: None,
            pin_prompt: "PIN".into(),
            uses_keypad,
        };
        // The request's own sequence is 5; the certificates follow it.
        let mut last = 5;
        let shown = number_certificates(&mut last, vec![certificate(false), certificate(true)]);
        assert_eq!((shown[0].sequence, shown[1].sequence, last), (6, 7, 7));
        let next = number_certificates(&mut last, vec![certificate(false)]);
        assert_eq!(next[0].sequence, 8, "a later offer reuses none");
        let offer = WebOffer {
            binding: batch(Style::Visible, None).binding,
            sequence: 1,
            asked: Some(5),
            expires: None,
            pin_asked: Some(5),
            certificates: shown.iter().map(|c| (c.sequence, c.uses_keypad)).collect(),
            response: None,
        };
        let read = |service, sequence, text: &str| {
            let answer = AnswerText::new(text.into());
            let accepted = offer.accept(service, sequence, answer, Instant::now())?;
            Some(match accepted {
                Offered::WebLogin => "web".to_owned(),
                Offered::Passkey(pin) => format!("passkey {}", pin.as_str()),
                Offered::Smartcard { certificate, pin } => {
                    format!("card {certificate} {}", pin.as_str())
                }
            })
        };
        const CARD: AuthService = AuthService::SssdSmartcard;
        for (service, sequence, text, expected) in [
            (AuthService::WebLogin, 5, "", Some("web")),
            (AuthService::Passkey, 5, "4711", Some("passkey 4711")),
            (CARD, 6, "4711", Some("card 0 4711")),
            (CARD, 7, "", Some("card 1 ")),
            // An empty PIN without a keypad, and one typed where it has one.
            (CARD, 6, "", None),
            (CARD, 7, "4711", None),
            // Another offer's, the other mechanisms' and a later sequence.
            (CARD, 5, "4711", None),
            (CARD, 8, "4711", None),
            (AuthService::WebLogin, 7, "", None),
            (AuthService::Passkey, 6, "4711", None),
            (AuthService::Password, 6, "4711", None),
            (AuthService::Smartcard, 6, "4711", None),
        ] {
            assert_eq!(
                read(service, sequence, text).as_deref(),
                expected,
                "{service:?} {sequence} {text}"
            );
        }
    }

    #[test]
    fn a_choice_list_takes_only_an_offered_key_for_its_own_question() {
        let answer = |text: &str| AnswerText::new(text.into());
        let mut list = batch(
            Style::Visible,
            Some(vec![
                ("cert-1".into(), "Login".into()),
                ("cert-2".into(), "Signing".into()),
            ]),
        );
        // Not a key, a label, nothing, and a key for another question: the
        // list stays out, unanswered.
        for (sequence, text) in [
            (3, "cert-3"),
            (3, "Signing"),
            (3, ""),
            (2, "cert-2"),
            (4, "cert-2"),
        ] {
            assert!(
                !list.take_answer(sequence, answer(text)),
                "{sequence} {text}"
            );
            assert_eq!(list.asked, Some(3));
            assert!(list.answers.is_empty());
        }
        assert!(list.take_answer(3, answer("cert-2")));
        assert_eq!(list.answers[0].text.as_ref().unwrap().as_str(), "cert-2");
        assert_eq!(list.asked, None);
        // Answered once.
        assert!(!list.take_answer(3, answer("cert-1")));
        // A plain question takes any text.
        assert!(batch(Style::Secret, None).take_answer(3, answer("4711")));
    }
}
