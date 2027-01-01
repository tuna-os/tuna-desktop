//! GNOME 51's `AuthPrompt` authentication flow as a pure state machine,
//! shared by the lock screen (`tuna-shell-gtk`) and the login screen
//! (`tuna-greeter`), as gnome-shell shares `authPrompt.js` between its
//! unlock dialog and GDM's login dialog.
//!
//! Something else runs the conversations (GDM's role: on the lock screen
//! the compositor's PAM conversations, the fingerprint service's through
//! `pam_fprintd` on `tuna-lock-fingerprint`; on the login screen GDM's own
//! `UserVerifier`); this machine is GNOME Shell's side of them, combining:
//!
//! - `AuthPrompt` (<https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/gdm/authPrompt.js>):
//!   `_onAskQuestion`, `_activateNext`, `updateEntry`, `setQuestion`,
//!   `updateSensitivity`, `_onVerificationFailed`, `reset`, `cancel`, the
//!   prompt step and the preemptive answer;
//! - `ShellUserVerifier` (<https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/gdm/userVerifier.js>):
//!   the message queue, its read time and priority messages;
//! - `AuthServices` / `AuthServicesLegacy`
//!   (<https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/gdm/authServices.js>,
//!   <https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/gdm/authServicesLegacy.js>):
//!   which service's info, problem and query reach the prompt, the
//!   fingerprint hint, conversation-stopped and the reset that follows;
//! - `UnlockDialog` (<https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/ui/unlockDialog.js>):
//!   `_ensureAuthPrompt`, `_maybeDestroyAuthPrompt` and `_onReset`.
//!
//! It never touches GTK: inputs are method calls, whoever runs the
//! conversations is a [`Host`], and what the widgets must show is a
//! [`View`] plus one-shot [`Effect`]s.

use std::collections::VecDeque;

#[cfg(feature = "gtk")]
pub mod choice_list;
#[cfg(feature = "gtk")]
pub mod entry;
#[cfg(feature = "gtk")]
pub mod secret_buffer;
#[cfg(feature = "parts")]
pub mod smartcard;
#[cfg(feature = "parts")]
pub mod web_address;
#[cfg(feature = "gtk")]
pub mod web_login;

use tuna_shell_control::{AuthEvent, AuthService, SmartcardCertificate};
use zeroize::Zeroizing;

/// The answer itself, for the host, which wipes it from here on.
fn handed_over(mut answer: Zeroizing<String>) -> String {
    std::mem::take(&mut *answer)
}

/// userVerifier.js `USER_READ_TIME`: 48 ms to read each character.
pub const USER_READ_TIME_MS: u64 = 48;
/// userVerifier.js `USER_READ_TIME_MIN`: a message stays at least 2 s.
pub const USER_READ_TIME_MIN_MS: u64 = 2000;
/// authServices.js `_waitPendingMessages`: a failed conversation waits at
/// most 10 s for queued messages before the prompt resets.
pub const WAIT_PENDING_MESSAGES_MS: u64 = 10_000;
/// The pause before restarting a prompt left with no conversation by
/// Problem-less Denied results (a helper may still be retiring).
pub const RESTART_BACKOFF_MS: u64 = 500;
/// The entry's hint before any question, and GNOME's own label for PAM's
/// `Password:` (authPrompt.js `_onAskQuestion`).
pub const DEFAULT_QUESTION: &str = "Password";
/// What the shut entry is named while a smart-card conversation has not
/// asked yet (authServicesLegacy.js' mechanism name): never "Password",
/// which is a different secret.
pub const SMARTCARD_NAME: &str = "Smartcard";
/// What the lock screen's clock says while the smart card is the chosen
/// mechanism (authServices.js `RoleProperties`, the smart card's `hint`).
pub const SMARTCARD_CLOCK_HINT: &str = "Insert smartcard";
/// Web login's name in Login Options and, while its offer is on the way, on
/// the shut entry.
pub const WEB_LOGIN_NAME: &str = "Web Login";
/// The passkey's name in Login Options and, while its offer is on the way,
/// on the shut entry.
pub const PASSKEY_NAME: &str = "Passkey";
/// authServicesSSSDSwitchable.js: the title of a smart card's certificates.
pub const SELECT_IDENTITY: &str = "Select Identity";
/// authServicesSSSDSwitchable.js: what stands in their place without a card.
pub const INSERT_SMARTCARD: &str = "Insert Smartcard";
/// authServicesSSSDSwitchable.js: the warning before a passkey locks, `%d`
/// the tries left ([`passkey_attempts_warning`]).
const PASSKEY_ATTEMPTS: &str =
    "You have %d attempts left. If the passkey gets locked, you may not able to access your account.";
/// GDM 51's `get_generic_error_message` for `gdm-smartcard`: shown when the
/// service is unavailable and the prompt goes back to the password.
pub const SMARTCARD_FAILED: &str =
    "Sorry, smart card authentication didn’t work. Please try again.";
/// Shown when the key of a passkey added on this computer is not there (or is
/// not one that was added), and the prompt goes back to the password.
pub const PASSKEY_MISSING: &str = "Insert the security key you added, then choose Passkey again.";
/// GNOME's wrong-password message, shown by the single-password fallback.
pub const LEGACY_FAILED: &str = "Sorry, that didn't work. Please try again.";
/// userVerifier.js `_reportInitError`: a conversation that could not start.
pub const INIT_ERROR: &str = "Authentication error";
/// How long the lock prompt may wait on its conversations with the entry
/// shut and nothing arriving before it resets itself
/// ([`Host::stall_reset_ms`]). Past the compositor's own bounds on a
/// lock conversation (a 30 s backend phase, then a cancel of at most
/// about 10 s), so it only catches a wait nothing else will end.
pub const LOCK_STALL_RESET_MS: u64 = 45_000;
/// authServicesLegacy.js `FINGERPRINT_READY_TIMEOUT_MS`: how long the
/// reader must have been waiting before the prompt names fingerprint as a
/// method running in the background.
pub const FINGERPRINT_READY_TIMEOUT_MS: u64 = 500;

/// userVerifier.js `MessageType`, in priority order (`NONE` is a hidden
/// message: `None` text).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MessageKind {
    Hint = 1,
    Info = 2,
    Error = 3,
}

impl MessageKind {
    /// The `type=` of the trace line.
    pub fn trace_name(self) -> &'static str {
        match self {
            Self::Hint => "hint",
            Self::Info => "info",
            Self::Error => "problem",
        }
    }
}

/// The entry hint for a PAM question (authPrompt.js `_onAskQuestion`):
/// `Password:` becomes GNOME's own "Password"; anything else loses one
/// trailing colon (ASCII or full-width) with the spaces after it
/// (`/[:：] *$/`), then surrounding white space.
pub fn question_label(question: &str) -> String {
    if question == "Password:" || question == "Password: " {
        return DEFAULT_QUESTION.to_owned();
    }
    let unspaced = question.trim_end_matches(' ');
    let stripped = unspaced
        .strip_suffix(':')
        .or_else(|| unspaced.strip_suffix('：'))
        .unwrap_or(question);
    stripped.trim().to_owned()
}

/// What the passkey's PIN prompt warns of: its last three attempts.
pub fn passkey_attempts_warning(attempts: i64) -> Option<String> {
    (1..=3)
        .contains(&attempts)
        .then(|| PASSKEY_ATTEMPTS.replace("%d", &attempts.to_string()))
}

/// authServicesLegacy.js `_handleOnInfo`: what the prompt says while the
/// fingerprint reader waits, by reader type.
pub fn fingerprint_hint(swipe: bool) -> &'static str {
    if swipe {
        "(or swipe finger across reader)"
    } else {
        "(or place finger on reader)"
    }
}

/// userVerifier.js `GDM_MESSAGE_TIME_MULTIPLIER`: a positive number, else 1.
pub fn parse_message_multiplier(value: Option<&str>) -> f64 {
    value
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1.0)
}

/// userVerifier.js `_getIntervalForMessage`: how long a message holds the
/// queue, `max(48 ms × length, 2000 ms) × multiplier`; nothing for a
/// hidden message. The length is JavaScript's (UTF-16 code units).
pub fn message_interval_ms(text: Option<&str>, multiplier: f64) -> u64 {
    let Some(text) = text.filter(|t| !t.is_empty()) else {
        return 0;
    };
    let length = text.encode_utf16().count() as u64;
    let base = (length * USER_READ_TIME_MS).max(USER_READ_TIME_MIN_MS);
    (base as f64 * multiplier).round() as u64
}

/// The compositor's verification commands and the shell settings the
/// flow reads. Each command returns its request id, `None` when it could
/// not be sent.
pub trait Host {
    fn begin(&self, service: AuthService) -> Option<u64>;
    fn answer(&self, service: AuthService, sequence: u32, answer: String) -> Option<u64>;
    fn cancel(&self) -> Option<u64>;
    /// The single-password `Unlock` command (no conversation backend).
    fn unlock(&self, password: String) -> Option<u64>;
    /// `org.gnome.login-screen enable-fingerprint-authentication`.
    fn fingerprint_enabled(&self) -> bool;
    /// Whether the smart card is a mechanism the user may choose
    /// (`org.gnome.login-screen enable-smartcard-authentication`). The
    /// login screen chooses among GDM's services itself and leaves it off.
    fn smartcard_enabled(&self) -> bool {
        false
    }
    /// Whether the session's user added a passkey on this computer, which
    /// GDM's `gdm-passkey` checks. It is a mechanism of its own beside the
    /// password, as the smart card is; SSSD's passkey, which
    /// [`Self::web_login_enabled`] allows, has the same name and takes its
    /// place while it is offered.
    fn passkey_enabled(&self) -> bool {
        false
    }
    /// Whether web login, the passkey and SSSD's smart card may run beside the
    /// password (`org.gnome.login-screen enable-switchable-authentication`). Each is a
    /// choice only once the compositor offers it. The login screen runs SSSD's mechanisms
    /// itself and leaves it off.
    fn web_login_enabled(&self) -> bool {
        false
    }
    /// How long a wiggle runs now (0 with animations off).
    fn wiggle_ms(&self) -> u64;
    /// authServices.js `_canRetry`: whether a failed verification may
    /// begin again. The unlock dialog always may (`reauthOnly`); the login
    /// screen allows `org.gnome.login-screen allowed-failures`.
    fn can_retry(&self) -> bool {
        true
    }
    /// authServices.js `cancelRequested`: Back or Escape is handled by
    /// the conversation itself (a step back inside a mechanism, such as
    /// web login's dialog back to its button); the prompt then only steps
    /// back. The lock screen's conversations never do.
    fn cancel_requested(&self) -> bool {
        false
    }
    /// The prompt's watchdog: with the entry shut while verification
    /// runs (an answer being checked, a conversation starting) and
    /// nothing arriving for this long, the prompt resets and begins again
    /// with the entry open, as Escape and a key would. `None` (the
    /// default, the login screen's) never resets: GDM's own conversations
    /// may legitimately wait, e.g. on a push approval.
    fn stall_reset_ms(&self) -> Option<u64> {
        None
    }
}

/// One item of an [`Ask::Choices`] list (authList.js `addItem`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// What choosing it answers.
    pub key: String,
    pub title: String,
    pub subtitle: Option<String>,
}

/// A step the prompt shows instead of its entry (authPrompt.js
/// `_onShowChoiceList`, `_onShowButton`, `_onWebLogin`). Each is a query
/// of the conversation: what is chosen answers it, through the same
/// sequence as a typed answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// A titled list (`_authList`); choosing an item answers its key. A
    /// list without items is an instruction alone (insert the key, touch
    /// it) that nothing answers.
    Choices {
        prompt: String,
        choices: Vec<Choice>,
    },
    /// One button (`_authButton`); pressing it answers "".
    Button { label: String },
    /// webLogin.js `WebLoginDialog`: the message, the URL (as text and QR
    /// code), the login code, Cancel and Done; Done answers "" and the
    /// dialog waits (`_startLoading`) for the outcome.
    WebLogin {
        message: String,
        url: String,
        code: Option<String>,
    },
}

impl Ask {
    fn kind(&self) -> &'static str {
        match self {
            Self::Choices { .. } => "choices",
            Self::Button { .. } => "button",
            Self::WebLogin { .. } => "web-login",
        }
    }
}

/// What the prompt widgets show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// A hidden (password) entry, else a visible one.
    pub secret: bool,
    /// The entry's hint and accessible label.
    pub hint: String,
    /// Whether the entry and Submit take input.
    pub sensitive: bool,
    /// Back shown and targetable (`promptStep > 1`).
    pub back: bool,
    pub message: Option<(String, MessageKind)>,
    /// The step shown instead of the entry, if any.
    pub ask: Option<Ask>,
    /// Web login's Done was pressed: the dialog waits, only Cancel works.
    pub loading: bool,
    /// authPrompt.js `_entryArea.visible`: hidden by `clear()` until a
    /// question (`setQuestion`) or a non-error message shows it. The lock
    /// screen keeps its entry and ignores this.
    pub entry: bool,
    /// The entry's hint is a question's (`clear()` blanks it otherwise).
    pub hinted: bool,
    /// Fingerprint runs beside the prompt (authServicesLegacy.js
    /// `_setFingerprintReady`): the one mechanism GNOME lists as a
    /// background method (`RoleProperties` without `selectable`) in the
    /// unlock dialog's `AuthMenuButtonIndicator`.
    pub background_fingerprint: bool,
}

/// One-shot work for the widgets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Call [`AuthMachine::timeout`] with `token` after `ms`.
    Timer { token: u64, ms: u64 },
    /// Empty the entry.
    ClearEntry,
    /// Give the entry the keyboard focus.
    Focus,
    /// Wiggle the entry area (failed answer).
    WiggleEntry,
    /// Wiggle the message (fingerprint problem).
    WiggleMessage,
    /// Tell assistive technologies (GNOME's assertive notification).
    Announce(String),
    /// Bring the prompt page back.
    ShowPrompt,
    /// A `TUNA_LOCK_TRACE` line, without the program prefix.
    Trace(String),
    /// Verification failed for good (authServices.js `_verificationFailed`
    /// done trying: a `reset` that is not soft): the prompt has stopped,
    /// and the login dialog goes back to its user list. Never sent while
    /// [`Host::can_retry`] holds.
    GiveUp,
}

/// authPrompt.js `AuthPromptStatus`, minus the states the unlock prompt
/// never keeps (`VERIFICATION_CANCELLED` ends in [`AuthMachine::stop`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    NotVerifying,
    Verifying,
    InProgress,
    Failed,
    Succeeded,
}

#[derive(Clone, Debug, PartialEq)]
struct Message {
    service: AuthService,
    text: Option<String>,
    kind: MessageKind,
    wiggle: bool,
    interval: u64,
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

/// A web login the compositor offered ([`AuthEvent::WebLogin`]).
struct WebOffer {
    sequence: u32,
    button: Option<String>,
    message: String,
    url: String,
    code: Option<String>,
}

/// A passkey the compositor offered ([`AuthEvent::Passkey`]).
struct PasskeyOffer {
    sequence: u32,
    key_connected: bool,
    init_instruction: String,
    pin_prompt: String,
    pin_attempts: u32,
    touch_instruction: String,
}

/// SSSD's smart card, offered by the compositor
/// ([`AuthEvent::SssdSmartcard`]).
struct SmartcardOffer {
    /// Empty without a card.
    certificates: Vec<SmartcardCertificate>,
    /// The certificate whose PIN is asked.
    chosen: Option<usize>,
    /// A card came or went since: only a fresh request says what is in now.
    stale: bool,
}

impl SmartcardOffer {
    fn chosen(&self) -> Option<&SmartcardCertificate> {
        self.certificates.get(self.chosen?)
    }
}

/// The lock prompt's authentication state, shared by every monitor.
pub struct AuthMachine {
    multiplier: f64,
    status: Status,
    /// The mechanism the entry answers (userVerifier.js
    /// `selectedMechanism`): the password, or the smart card or the passkey
    /// added on this computer once chosen. SSSD's passkey is in `beside`.
    selected: AuthService,
    /// The smart card's PIN is being checked (authServicesLegacy.js
    /// `_smartcardInProgress`).
    smartcard_in_progress: bool,
    /// The chosen smart card or passkey said Unavailable: its Denied goes
    /// back to the password.
    selected_unavailable: bool,
    /// The current begin of the selected mechanism and of fingerprint, by
    /// request id.
    password: Option<u64>,
    fingerprint: Option<u64>,
    /// The current begin of web login, beside the selected mechanism's. It
    /// offers the passkey and SSSD's smart card too: all belong to one request.
    web: Option<u64>,
    web_problem: bool,
    web_offer: Option<WebOffer>,
    passkey_offer: Option<PasskeyOffer>,
    smartcard_offer: Option<SmartcardOffer>,
    /// SSSD's only certificate was answered by itself, for its reader's
    /// keypad: a prompt that starts over goes back to the password instead of
    /// answering again and again.
    keypad_answered: bool,
    /// Web login, the passkey or SSSD's smart card is the chosen mechanism: the
    /// prompt shows it in place of `selected`'s, whose conversation (and
    /// question) waits behind it.
    beside: Option<AuthService>,
    /// The dialog is up, not the button before it.
    web_dialog: bool,
    /// Done was pressed, or the passkey's or the smart card's PIN sent: the
    /// dialog, the touch instruction or the shut entry waits for the outcome.
    web_waiting: bool,
    /// A Problem arrived for the current request (its Denied is a
    /// failure, not a cancellation).
    password_problem: bool,
    fingerprint_problem: bool,
    /// Fingerprint said Unavailable: no hint, no restart until a reset.
    fingerprint_unavailable: bool,
    /// authServicesLegacy.js `mechanism.ready`: the reader waits beside
    /// the prompt. Soft resets keep it.
    fingerprint_ready: bool,
    /// The [`FINGERPRINT_READY_TIMEOUT_MS`] wait before it, by timer token.
    fingerprint_ready_wait: Option<u64>,
    /// Password said Unavailable this lock cycle: single-password unlock.
    legacy: bool,
    legacy_pending: Option<u64>,
    /// Cancelled begins whose results are still owed; new begins wait
    /// for them (the compositor's retirement barrier).
    retiring: Vec<u64>,
    begin_wanted: bool,
    /// Begin again once the connection can carry it (after a reconnect
    /// or a begin that could not be sent).
    resume_wanted: bool,
    /// The unanswered question's sequence.
    query: Option<u32>,
    /// authPrompt.js `_queryingService === 'gdm-password'`.
    queried: bool,
    step: u32,
    preemptive_answer: Option<Zeroizing<String>>,
    preemptive_input: bool,
    /// An answer held until queued messages are read
    /// (`_completePendingCallback` awaits `handlePendingMessages`).
    deferred: Option<(u64, u32, Zeroizing<String>)>,
    /// A held answer the queue released (`no-more-messages`), sent once
    /// the input that drained the queue is handled.
    ready_answer: Option<(u64, u32, Zeroizing<String>)>,
    /// The soft reset waiting on queued messages, by timer token.
    reset_wait: Option<u64>,
    /// The soft reset is due once the current input is handled.
    ready_reset: bool,
    /// The due reset is a hard one ([`Host::can_retry`] said no).
    done_trying: bool,
    /// The backoff before restarting a prompt whose conversations all
    /// ended without a Problem, by timer token.
    restart_wait: Option<u64>,
    /// The watchdog on a shut entry ([`Host::stall_reset_ms`]), by timer
    /// token.
    stall: Option<u64>,
    queue: VecDeque<Message>,
    queue_timer: Option<u64>,
    shown: Option<(AuthService, MessageKind)>,
    next_token: u64,
    entry_has_text: bool,
    secret: bool,
    hint: String,
    sensitive: bool,
    message: Option<(String, MessageKind)>,
    effects: Vec<Effect>,
    ask: Option<Ask>,
    loading: bool,
    entry: bool,
    hinted: bool,
}

impl AuthMachine {
    pub fn new(multiplier: f64) -> Self {
        Self {
            multiplier,
            status: Status::NotVerifying,
            selected: AuthService::Password,
            smartcard_in_progress: false,
            selected_unavailable: false,
            password: None,
            fingerprint: None,
            web: None,
            web_problem: false,
            web_offer: None,
            passkey_offer: None,
            smartcard_offer: None,
            keypad_answered: false,
            beside: None,
            web_dialog: false,
            web_waiting: false,
            password_problem: false,
            fingerprint_problem: false,
            fingerprint_unavailable: false,
            fingerprint_ready: false,
            fingerprint_ready_wait: None,
            legacy: false,
            legacy_pending: None,
            retiring: Vec::new(),
            begin_wanted: false,
            resume_wanted: false,
            query: None,
            queried: false,
            step: 0,
            preemptive_answer: None,
            preemptive_input: false,
            deferred: None,
            ready_answer: None,
            reset_wait: None,
            ready_reset: false,
            done_trying: false,
            restart_wait: None,
            stall: None,
            queue: VecDeque::new(),
            queue_timer: None,
            shown: None,
            next_token: 0,
            entry_has_text: false,
            secret: true,
            hint: DEFAULT_QUESTION.to_owned(),
            sensitive: true,
            message: None,
            ask: None,
            loading: false,
            entry: false,
            hinted: false,
            effects: Vec::new(),
        }
    }

    pub fn view(&self) -> View {
        match self.beside {
            Some(AuthService::Passkey) => return self.passkey_view(),
            Some(AuthService::SssdSmartcard) => return self.smartcard_view(),
            Some(_) => return self.web_view(),
            None => {}
        }
        View {
            secret: self.secret,
            hint: self.hint.clone(),
            sensitive: self.sensitive,
            back: self.step > 1,
            message: self.message.clone(),
            ask: self.ask.clone(),
            loading: self.loading,
            entry: self.entry,
            hinted: self.hinted,
            background_fingerprint: self.fingerprint_ready,
        }
    }

    /// The prompt with web login chosen: its button or dialog, or a shut
    /// entry while no offer is there.
    fn web_view(&self) -> View {
        let ask = self.web_offer.as_ref().map(|offer| match &offer.button {
            Some(label) if !self.web_dialog => Ask::Button {
                label: label.clone(),
            },
            _ => Ask::WebLogin {
                message: offer.message.clone(),
                url: offer.url.clone(),
                code: offer.code.clone(),
            },
        });
        View {
            secret: true,
            hint: WEB_LOGIN_NAME.to_owned(),
            sensitive: ask.is_some() && self.status != Status::Succeeded,
            // The dialog has its own Cancel.
            back: !matches!(ask, Some(Ask::WebLogin { .. })),
            message: self.message.clone(),
            ask,
            loading: self.web_waiting,
            entry: self.entry,
            hinted: self.hinted,
            background_fingerprint: self.fingerprint_ready,
        }
    }

    /// The prompt with the passkey chosen: the instruction to insert the key,
    /// the PIN's entry, then the instruction to touch the key; a shut entry
    /// while no offer is there.
    fn passkey_view(&self) -> View {
        let instruction = self.passkey_instruction();
        let hint = match &self.passkey_offer {
            Some(offer) if self.pin_asked() => question_label(&offer.pin_prompt),
            _ => PASSKEY_NAME.to_owned(),
        };
        View {
            secret: true,
            hint,
            sensitive: (self.pin_asked() || instruction.is_some())
                && self.status != Status::Succeeded,
            back: true,
            message: self.message.clone(),
            ask: instruction.map(|text| Ask::Choices {
                prompt: text.to_owned(),
                choices: Vec::new(),
            }),
            loading: false,
            entry: self.entry,
            hinted: self.hinted,
            background_fingerprint: self.fingerprint_ready,
        }
    }

    /// The prompt with SSSD's smart card chosen: its certificates, the
    /// instruction to insert the card or to use the reader's keypad, or the
    /// PIN's entry; a shut entry while no offer is there or the PIN is checked.
    fn smartcard_view(&self) -> View {
        let offer = self.smartcard_offer.as_ref();
        let chosen = offer.and_then(SmartcardOffer::chosen);
        let ask = match (offer, chosen) {
            (Some(_), Some(cert)) if cert.uses_keypad => Some(Ask::Choices {
                prompt: cert.pin_prompt.clone(),
                choices: Vec::new(),
            }),
            (Some(offer), None) => Some(Ask::Choices {
                prompt: if offer.certificates.is_empty() {
                    INSERT_SMARTCARD
                } else {
                    SELECT_IDENTITY
                }
                .to_owned(),
                choices: offer
                    .certificates
                    .iter()
                    .map(|cert| Choice {
                        key: cert.sequence.to_string(),
                        title: cert.title.clone(),
                        subtitle: cert.subtitle.clone(),
                    })
                    .collect(),
            }),
            _ => None,
        };
        let hint = match chosen.filter(|cert| !cert.uses_keypad) {
            Some(cert) => question_label(&cert.pin_prompt),
            None => SMARTCARD_NAME.to_owned(),
        };
        View {
            secret: true,
            hint,
            sensitive: (ask.is_some() || self.certificate_pin_asked().is_some())
                && self.status != Status::Succeeded,
            back: true,
            message: self.message.clone(),
            ask,
            loading: false,
            entry: self.entry,
            hinted: self.hinted,
            background_fingerprint: self.fingerprint_ready,
        }
    }

    /// The wire sequence of the certificate whose PIN may be typed, if none
    /// was sent yet.
    fn certificate_pin_asked(&self) -> Option<u32> {
        let cert = self.smartcard_offer.as_ref()?.chosen()?;
        (!self.web_waiting && !cert.uses_keypad).then_some(cert.sequence)
    }

    /// Whether the passkey's PIN may be typed: its key is in and none was
    /// sent yet.
    fn pin_asked(&self) -> bool {
        !self.web_waiting && self.passkey_offer.as_ref().is_some_and(|o| o.key_connected)
    }

    /// What the passkey tells the user to do with the key, if anything.
    fn passkey_instruction(&self) -> Option<&str> {
        let offer = self.passkey_offer.as_ref()?;
        if self.web_waiting {
            Some(offer.touch_instruction.as_str()).filter(|text| !text.is_empty())
        } else {
            (!offer.key_connected).then_some(offer.init_instruction.as_str())
        }
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    /// authPrompt.js `promptStep`.
    pub fn prompt_step(&self) -> u32 {
        self.step
    }

    /// The single-password request in flight.
    pub fn legacy_pending(&self) -> Option<u64> {
        self.legacy_pending
    }

    /// Whether password verification fell back to single-password unlock.
    pub fn legacy(&self) -> bool {
        self.legacy
    }

    /// The prompt page is coming up (unlockDialog.js `_showPrompt` →
    /// `_ensureAuthPrompt`): a prompt not verifying resets and begins;
    /// a printable key that lifted the curtain starts preemptive input
    /// (`startPreemptiveInput`).
    pub fn show_prompt(&mut self, host: &dyn Host, preemptive: bool) {
        if matches!(self.status, Status::NotVerifying | Status::Failed) {
            self.reset(host);
            self.begin(host);
            // `updateSensitivity({sensitive: verificationStatus ===
            // NOT_VERIFYING})` with the status from before the reset; a
            // failed begin keeps the entry for the retry.
            self.set_sensitive(true);
        }
        if preemptive && self.selected() == AuthService::Password {
            self.preemptive_input = true;
            self.set_sensitive(true);
        }
        self.flush(host);
    }

    /// Enter or Submit (authPrompt.js `_activateNext`).
    pub fn submit(&mut self, host: &dyn Host, text: String) {
        let text = Zeroizing::new(text);
        if self.beside.is_some() {
            if self.status != Status::Succeeded {
                match self.beside {
                    Some(AuthService::Passkey) => self.submit_pin(host, text),
                    Some(AuthService::SssdSmartcard) => self.submit_certificate_pin(host, text),
                    _ => return,
                }
                self.flush(host);
            }
            return;
        }
        if !self.sensitive || self.status == Status::Succeeded || self.ask.is_some() {
            return;
        }
        if self.legacy {
            self.legacy_submit(host, text);
        } else {
            self.status = Status::InProgress;
            self.set_sensitive(false);
            match self.query.take() {
                Some(sequence) => self.complete_pending(host, sequence, text),
                None => self.preemptive_answer = Some(text),
            }
            self.preemptive_input = false;
        }
        self.flush(host);
    }

    /// The entry's text changed (authPrompt.js: the message fades unless
    /// messages are still queued).
    pub fn text_changed(&mut self, has_text: bool) {
        self.entry_has_text = has_text;
        self.fade_unless_pending();
    }

    /// Back or Escape (authPrompt.js `cancel`): from a later step, back to
    /// the first; otherwise stop. Returns whether the clock comes back.
    pub fn cancel(&mut self, host: &dyn Host) -> bool {
        if self.beside.is_some() && self.status != Status::Succeeded {
            self.cancel_beside(host);
            self.flush(host);
            return false;
        }
        // `_handleCancel`: the conversation may take the step back itself
        // (two steps off: its next prompt counts one again).
        if self.status != Status::Succeeded && host.cancel_requested() {
            self.step = self.step.saturating_sub(2);
            self.flush(host);
            return false;
        }
        let clock = match self.status {
            Status::Succeeded => false,
            _ if self.step > 1 => {
                self.soft_restart(host);
                false
            }
            _ => {
                self.stop(host);
                true
            }
        };
        self.flush(host);
        clock
    }

    /// The conversation asked for a soft reset (authServices `reset`
    /// with `softReset`: a mechanism was chosen, a smartcard came or
    /// went, web login timed out): verification begins again for the
    /// same user, unless it already succeeded.
    pub fn restart(&mut self, host: &dyn Host) {
        if self.status != Status::Succeeded {
            self.soft_restart(host);
        }
        self.flush(host);
    }

    /// The mechanisms the user may choose, in GNOME's order
    /// (authServicesLegacy.js `Mechanisms`, `selectable`): one alone needs
    /// no menu. Without conversations there is only the password.
    pub fn mechanisms(&self, host: &dyn Host) -> Vec<AuthService> {
        let mut mechanisms = vec![AuthService::Password];
        // GNOME lists each role once: SSSD's smart card while it is offered,
        // unless GDM's own is the one in use.
        if self.beside == Some(AuthService::SssdSmartcard)
            || (self.smartcard_offer.is_some() && self.selected != AuthService::Smartcard)
        {
            mechanisms.push(AuthService::SssdSmartcard);
        } else if !self.legacy && host.smartcard_enabled() {
            mechanisms.push(AuthService::Smartcard);
        }
        // Only an offer (or a passkey added here) makes these a choice: most
        // users have none.
        let added =
            self.selected == AuthService::Passkey || (!self.legacy && host.passkey_enabled());
        for (service, offered) in [
            (AuthService::Passkey, added || self.passkey_offer.is_some()),
            (AuthService::WebLogin, self.web_offer.is_some()),
        ] {
            if offered || self.beside == Some(service) {
                mechanisms.push(service);
            }
        }
        mechanisms
    }

    /// The mechanism the prompt shows.
    pub fn selected(&self) -> AuthService {
        self.beside.unwrap_or(self.selected)
    }

    /// The user chose `service` (unlockDialog.js `_selectAuthMechanism`):
    /// verification starts over with it. What was typed for the other
    /// mechanism goes: a password is never offered as a PIN, nor a PIN as
    /// a password. Web login, the passkey and SSSD's smart card run beside the
    /// others, so going to them and back starts nothing over (but a smart card
    /// offered before a card came or went is asked for anew). Returns whether
    /// the mechanism changed.
    pub fn select(&mut self, host: &dyn Host, service: AuthService) -> bool {
        if !self.can_select()
            || service == self.selected()
            || !self.mechanisms(host).contains(&service)
        {
            return false;
        }
        self.leave_beside(host);
        let restart = if self.runs_beside(service) {
            self.show_beside(host, service)
        } else {
            let changed = service != self.selected;
            if changed {
                self.use_mechanism(service);
            }
            changed
        };
        self.effects.push(Effect::Trace(format!(
            "lock auth select service={}",
            service_name(service)
        )));
        if restart && self.verifying() {
            self.soft_restart(host);
        }
        self.flush(host);
        true
    }

    /// Whether choosing `service` shows what SSSD offers beside the selected
    /// mechanism. A passkey is SSSD's while that is offered, unless the one
    /// added on this computer is in use.
    fn runs_beside(&self, service: AuthService) -> bool {
        match service {
            AuthService::WebLogin | AuthService::SssdSmartcard => true,
            AuthService::Passkey => {
                self.passkey_offer.is_some() && self.selected != AuthService::Passkey
            }
            AuthService::Password | AuthService::Smartcard | AuthService::Fingerprint => false,
        }
    }

    /// Web login, the passkey or SSSD's smart card takes the prompt: nothing
    /// typed for the password stays, while its question waits. Returns whether
    /// verification must start over first.
    fn show_beside(&mut self, host: &dyn Host, service: AuthService) -> bool {
        self.beside = Some(service);
        self.web_dialog = false;
        self.preemptive_answer = None;
        self.preemptive_input = false;
        self.clear_entry();
        match service {
            AuthService::Passkey => self.show_passkey(host),
            AuthService::SssdSmartcard => {
                if self.smartcard_offer.as_ref().is_some_and(|o| o.stale) {
                    return true;
                }
                self.show_smartcard(host);
            }
            _ => {}
        }
        false
    }

    /// The smart card's step came on the prompt (authServicesSSSDSwitchable.js
    /// `_startSmartcardLogin`): the only certificate is chosen, several are
    /// listed, and without one the card is asked for.
    fn show_smartcard(&mut self, host: &dyn Host) {
        let Some(offer) = self.smartcard_offer.as_mut().filter(|_| !self.web_waiting) else {
            return;
        };
        offer.chosen = None;
        match offer.certificates.len() {
            0 => self
                .effects
                .push(Effect::Announce(INSERT_SMARTCARD.to_owned())),
            1 => self.choose_certificate(host, 0),
            _ => {}
        }
    }

    /// Ask for the PIN of certificate `index`. A reader with its own keypad
    /// takes it there: only the instruction shows, and the answer goes at once
    /// for SSSD to wait on the reader.
    fn choose_certificate(&mut self, host: &dyn Host, index: usize) {
        let Some(offer) = self.smartcard_offer.as_mut() else {
            return;
        };
        offer.chosen = Some(index);
        let lone = offer.certificates.len() == 1;
        let Some(cert) = offer.chosen() else {
            return;
        };
        if !cert.uses_keypad {
            self.effects.push(Effect::Focus);
            return;
        }
        let (sequence, instruction) = (cert.sequence, cert.pin_prompt.clone());
        self.effects.push(Effect::Announce(instruction));
        self.answer_certificate(host, sequence, String::new());
        self.keypad_answered = lone && self.web_waiting;
    }

    /// The chosen certificate's PIN from the entry, sent once.
    fn submit_certificate_pin(&mut self, host: &dyn Host, pin: Zeroizing<String>) {
        if let Some(sequence) = self.certificate_pin_asked().filter(|_| !pin.is_empty()) {
            self.answer_certificate(host, sequence, handed_over(pin));
        }
    }

    /// Answer the smart card: nothing typed stays, and the other mechanisms of
    /// the same request can no longer be answered.
    fn answer_certificate(&mut self, host: &dyn Host, sequence: u32, pin: String) {
        if host
            .answer(AuthService::SssdSmartcard, sequence, pin)
            .is_some()
        {
            self.web_waiting = true;
            self.web_offer = None;
            self.passkey_offer = None;
            self.clear_entry();
            self.effects.push(Effect::Trace(
                "lock auth answer service=sssd-smartcard".to_owned(),
            ));
        }
    }

    /// The passkey's step came on the prompt: say what to do with the key, or
    /// give the PIN's entry the focus and warn before the key locks.
    fn show_passkey(&mut self, host: &dyn Host) {
        if let Some(text) = self.passkey_instruction() {
            let text = text.to_owned();
            self.effects.push(Effect::Announce(text));
        }
        if !self.pin_asked() {
            return;
        }
        self.effects.push(Effect::Focus);
        let attempts = self.passkey_offer.as_ref().map_or(0, |o| o.pin_attempts);
        if let Some(text) = passkey_attempts_warning(attempts.into()) {
            self.queue_message(
                host,
                AuthService::Passkey,
                Some(text),
                MessageKind::Info,
                false,
            );
        }
    }

    /// Back to the mechanism behind web login, the passkey or SSSD's smart
    /// card, whose question is still there: a PIN typed so far never reaches it, and the warning
    /// about the key goes. The reset a failed login waits for would only take
    /// what is typed now, so it goes with it.
    fn leave_beside(&mut self, host: &dyn Host) {
        let Some(left) = self.beside.take() else {
            return;
        };
        self.web_dialog = false;
        self.keypad_answered = false;
        if left != AuthService::WebLogin {
            self.clear_entry();
            self.preemptive_input = false;
            self.filter_service_messages(host, left, MessageKind::Error);
            if self.shown.is_some_and(|(service, _)| service == left) {
                self.message = None;
                self.shown = None;
            }
        }
        if self.web.is_none() && self.password.is_some() {
            self.reset_wait = None;
            self.ready_reset = false;
        }
        if self.sensitive {
            self.effects.push(Effect::Focus);
        }
    }

    /// Back, Escape or the dialog's Cancel while web login, the passkey or
    /// SSSD's smart card shows (authServicesSSSDSwitchable.js `cancelRequested`): waiting for
    /// the outcome, start over; from the dialog, back to its button; else back
    /// to the password. Without its key the passkey starts over as well: only
    /// a fresh request says that the key is in by now. From the PIN of one of
    /// several certificates Back returns to their list; from a keypad's
    /// instruction always to the password, never to answer again by itself.
    fn cancel_beside(&mut self, host: &dyn Host) {
        if self.beside == Some(AuthService::SssdSmartcard) {
            let several = self
                .smartcard_offer
                .as_ref()
                .is_some_and(|o| o.certificates.len() > 1);
            let chosen = self.smartcard_offer.as_ref().and_then(|o| o.chosen());
            let keypad = chosen.is_some_and(|cert| cert.uses_keypad);
            if keypad {
                let waiting = self.web_waiting;
                self.select(host, self.selected);
                if waiting {
                    self.soft_restart(host);
                }
                return;
            }
            if chosen.is_some() && several && !self.web_waiting {
                self.clear_entry();
                self.show_smartcard(host);
                return;
            }
        }
        let keyless = self.beside == Some(AuthService::Passkey)
            && self
                .passkey_offer
                .as_ref()
                .is_some_and(|o| !o.key_connected);
        if self.web_waiting {
            self.soft_restart(host);
        } else if self.web_dialog && self.web_offer.as_ref().is_some_and(|o| o.button.is_some()) {
            self.web_dialog = false;
        } else {
            let behind = self.selected;
            self.select(host, behind);
            if keyless {
                self.soft_restart(host);
            }
        }
    }

    /// The passkey's PIN, sent once: nothing typed stays, and the web login of
    /// the same request can no longer be answered.
    fn submit_pin(&mut self, host: &dyn Host, pin: Zeroizing<String>) {
        let asked = self.pin_asked() && !pin.is_empty();
        let Some(offer) = self.passkey_offer.as_ref().filter(|_| asked) else {
            return;
        };
        let sequence = offer.sequence;
        if host
            .answer(AuthService::Passkey, sequence, handed_over(pin))
            .is_some()
        {
            self.web_waiting = true;
            self.web_offer = None;
            self.smartcard_offer = None;
            self.clear_entry();
            self.effects
                .push(Effect::Trace("lock auth answer service=passkey".to_owned()));
            self.show_passkey(host);
        }
    }

    /// The button opens the dialog; Done asks the compositor to look.
    fn press_web_login(&mut self, host: &dyn Host) {
        let Some(offer) = self.web_offer.as_ref().filter(|_| !self.web_waiting) else {
            return;
        };
        if offer.button.is_some() && !self.web_dialog {
            self.web_dialog = true;
            return;
        }
        if host
            .answer(AuthService::WebLogin, offer.sequence, String::new())
            .is_some()
        {
            self.web_waiting = true;
            self.passkey_offer = None;
            self.smartcard_offer = None;
            self.effects.push(Effect::Trace(
                "lock auth answer service=web-login".to_owned(),
            ));
        }
    }

    /// A certificate of the list was chosen, by its key.
    fn press_certificate(&mut self, host: &dyn Host, key: &str) {
        let index = self
            .smartcard_offer
            .as_ref()
            .filter(|offer| offer.chosen.is_none() && !self.web_waiting)
            .and_then(|offer| {
                let mut certificates = offer.certificates.iter();
                certificates.position(|cert| cert.sequence.to_string() == key)
            });
        if let Some(index) = index {
            self.choose_certificate(host, index);
        }
    }

    /// A smart card came or went (authServicesLegacy.js
    /// `_onSmartcardChanged`): the smart-card conversation starts over,
    /// except on an insertion while its PIN is being checked. So does SSSD's
    /// while it is chosen; only offered, it leaves the password alone and is
    /// asked for anew when it is chosen.
    pub fn smartcard_changed(&mut self, host: &dyn Host, inserted: bool) {
        if self.beside == Some(AuthService::SssdSmartcard) {
            if self.verifying() && !self.succeeded() && !(self.web_waiting && inserted) {
                // Another card, so a keypad may be answered for it.
                self.keypad_answered = false;
                self.soft_restart(host);
                self.flush(host);
            }
            return;
        }
        if let Some(offer) = self.smartcard_offer.as_mut() {
            offer.stale = true;
        }
        if self.selected != AuthService::Smartcard
            || !self.verifying()
            || self.succeeded()
            || (self.smartcard_in_progress && inserted)
        {
            return;
        }
        self.use_mechanism(AuthService::Smartcard);
        self.soft_restart(host);
        self.flush(host);
    }

    /// authPrompt.js `selectMechanism`: a mechanism may be chosen unless
    /// verification succeeded or an answer is being checked.
    pub fn can_select(&self) -> bool {
        !matches!(self.status, Status::Succeeded | Status::InProgress)
    }

    /// Set the prompt step (`selectMechanism` starts the chosen
    /// mechanism at 0, and puts the old step back when nothing changed).
    pub fn set_prompt_step(&mut self, step: u32) {
        self.step = step;
    }

    /// Whether verification succeeded.
    pub fn succeeded(&self) -> bool {
        self.status == Status::Succeeded
    }

    /// Whether verification runs or ended (authPrompt.js status other
    /// than `NOT_VERIFYING`).
    pub fn verifying(&self) -> bool {
        self.status != Status::NotVerifying
    }

    /// The conversation shows a step other than the entry (authPrompt.js
    /// `_onShowChoiceList`, `_onShowButton`, `_onWebLogin`).
    pub fn ask(&mut self, host: &dyn Host, request: u64, sequence: u32, ask: Ask) {
        if self.password != Some(request) || self.status == Status::Succeeded {
            return;
        }
        // `clear()`, as before a next question; and nothing typed for an
        // entry stays behind a list, even a first one.
        if self.queried || matches!(ask, Ask::Choices { .. }) {
            self.clear_entry();
        }
        self.queried = true;
        self.step += 1;
        self.query = Some(sequence);
        self.preemptive_answer = None;
        self.preemptive_input = false;
        self.effects.push(Effect::Trace(format!(
            "lock auth ask service={} step={} kind={}",
            service_name(self.selected),
            self.step,
            ask.kind()
        )));
        self.ask = Some(ask);
        self.entry = false;
        self.loading = false;
        self.set_sensitive(true);
        self.flush(host);
    }

    /// An item of the list, the button or web login's Done was activated
    /// (`_completePendingCallback(key)`): it answers the step once the
    /// queued messages are read.
    pub fn choose(&mut self, host: &dyn Host, answer: String) {
        if self.beside.is_some() {
            // The passkey's instructions take no answer.
            if self.status != Status::Succeeded {
                match self.beside {
                    Some(AuthService::WebLogin) => self.press_web_login(host),
                    Some(AuthService::SssdSmartcard) => self.press_certificate(host, &answer),
                    _ => {}
                }
            }
            self.flush(host);
            return;
        }
        if !self.sensitive || self.status == Status::Succeeded || self.loading {
            return;
        }
        let Some(ask) = self.ask.as_ref() else {
            return;
        };
        if matches!(ask, Ask::Choices { choices, .. } if choices.is_empty()) {
            return;
        }
        let Some(sequence) = self.query.take() else {
            return;
        };
        if matches!(ask, Ask::WebLogin { .. }) {
            self.loading = true;
        } else {
            self.ask = None;
            self.sensitive = false;
        }
        self.complete_pending(host, sequence, answer.into());
        self.flush(host);
    }

    /// The clock is back (unlockDialog.js `_maybeDestroyAuthPrompt`): the
    /// conversation and everything typed go.
    pub fn stop(&mut self, host: &dyn Host) {
        self.cancel_conversations(host);
        // The next prompt is a new one: the first mechanism again.
        self.selected = AuthService::Password;
        self.beside = None;
        self.keypad_answered = false;
        self.status = Status::NotVerifying;
        self.step = 0;
        self.query = None;
        self.queried = false;
        self.preemptive_answer = None;
        self.preemptive_input = false;
        self.resume_wanted = false;
        self.fingerprint_unavailable = false;
        self.set_fingerprint_ready(false);
        self.clear_message_queue();
        self.drop_waiters();
        self.clear_entry();
        self.secret = true;
        self.hint = DEFAULT_QUESTION.to_owned();
        self.ask = None;
        self.loading = false;
        self.entry = false;
        self.hinted = false;
        self.sensitive = true;
        self.flush(host);
    }

    /// One step of a conversation. Steps of requests no longer current
    /// are ignored.
    pub fn event(
        &mut self,
        host: &dyn Host,
        request: u64,
        service: AuthService,
        event: &AuthEvent,
    ) {
        // A passkey is either SSSD's, of web login's request, or the one added
        // on this computer, of the selected mechanism's.
        let beside = match service {
            AuthService::WebLogin | AuthService::SssdSmartcard => true,
            AuthService::Passkey => {
                self.selected != AuthService::Passkey || self.password != Some(request)
            }
            _ => false,
        };
        let current = match service {
            AuthService::Fingerprint => self.fingerprint,
            _ if beside => self.web,
            _ if service == self.selected => self.password,
            _ => None,
        };
        if current != Some(request) || self.status == Status::Succeeded {
            return;
        }
        match (service, event) {
            (_, event) if beside => self.web_login_event(host, event),
            // authServicesLegacy.js `_handleOnInfo` / `_handleOnProblem`.
            (
                AuthService::Password | AuthService::Smartcard | AuthService::Passkey,
                AuthEvent::Info { text },
            ) => {
                self.queue_message(host, service, Some(text.clone()), MessageKind::Info, false);
            }
            (
                AuthService::Password | AuthService::Smartcard | AuthService::Passkey,
                AuthEvent::Problem { text },
            ) => {
                self.password_problem = true;
                self.queue_priority_message(
                    host,
                    service,
                    Some(text.clone()),
                    MessageKind::Error,
                    false,
                );
            }
            (
                AuthService::Password | AuthService::Smartcard | AuthService::Passkey,
                AuthEvent::Query {
                    sequence,
                    question,
                    secret,
                },
            ) => self.ask_question(host, *sequence, question, *secret),
            (
                AuthService::Password | AuthService::Smartcard | AuthService::Passkey,
                AuthEvent::ChoiceQuery {
                    sequence,
                    prompt,
                    choices,
                },
            ) => {
                // authServicesLegacy.js `_handleOnChoiceListQuery`.
                let choices = choices
                    .iter()
                    .map(|(key, label)| Choice {
                        key: key.clone(),
                        title: label.clone(),
                        subtitle: None,
                    })
                    .collect();
                let prompt = prompt.clone();
                self.ask(host, request, *sequence, Ask::Choices { prompt, choices });
            }
            (AuthService::Password, AuthEvent::Unavailable) => self.fall_back(host),
            // Its Denied, sent once the conversation retired, goes back to
            // the password.
            (AuthService::Smartcard | AuthService::Passkey, AuthEvent::Unavailable) => {
                self.selected_unavailable = true
            }
            (AuthService::Fingerprint, AuthEvent::Problem { text }) => {
                self.fingerprint_problem = true;
                self.queue_priority_message(
                    host,
                    service,
                    Some(text.clone()),
                    MessageKind::Error,
                    true,
                );
            }
            // The reader is waiting: GNOME's own hint, not fprintd's text.
            (AuthService::Fingerprint, AuthEvent::FingerprintScan { swipe }) => {
                self.queue_message(
                    host,
                    service,
                    Some(fingerprint_hint(*swipe).to_owned()),
                    MessageKind::Hint,
                    false,
                );
                self.await_fingerprint_ready();
            }
            (AuthService::Fingerprint, AuthEvent::Unavailable) => {
                self.fingerprint_unavailable = true;
                self.set_fingerprint_ready(false);
                self.filter_service_messages(host, service, MessageKind::Error);
                if self.shown == Some((AuthService::Fingerprint, MessageKind::Hint)) {
                    self.message = None;
                    self.shown = None;
                }
            }
            // Fingerprint info is only a cue (the scan event is ours);
            // the other combinations do not occur.
            _ => {}
        }
        self.flush(host);
    }

    /// A new offer after an answered one belongs to the next request, which
    /// has nothing of the last one.
    fn next_request(&mut self) {
        if std::mem::take(&mut self.web_waiting) {
            self.web_offer = None;
            self.passkey_offer = None;
            self.smartcard_offer = None;
        }
    }

    /// A step of web login's conversation. Of one request the smart card comes
    /// first, then the passkey, then the web login, or `Unavailable` when it
    /// has none.
    fn web_login_event(&mut self, host: &dyn Host, event: &AuthEvent) {
        const SERVICE: AuthService = AuthService::WebLogin;
        match event {
            AuthEvent::SssdSmartcard { certificates } => {
                self.next_request();
                self.smartcard_offer = Some(SmartcardOffer {
                    certificates: certificates.clone(),
                    chosen: None,
                    stale: false,
                });
                self.effects.push(Effect::Trace(
                    "lock auth offer service=sssd-smartcard".to_owned(),
                ));
                if self.beside == Some(AuthService::SssdSmartcard) {
                    self.clear_entry();
                    self.show_smartcard(host);
                }
            }
            AuthEvent::Passkey {
                sequence,
                key_connected,
                init_instruction,
                pin_prompt,
                pin_attempts,
                touch_instruction,
            } => {
                self.next_request();
                self.passkey_offer = Some(PasskeyOffer {
                    sequence: *sequence,
                    key_connected: *key_connected,
                    init_instruction: init_instruction.clone(),
                    pin_prompt: pin_prompt.clone(),
                    pin_attempts: *pin_attempts,
                    touch_instruction: touch_instruction.clone(),
                });
                self.web_offer = None;
                self.web_dialog = false;
                self.effects
                    .push(Effect::Trace("lock auth offer service=passkey".to_owned()));
                if self.beside == Some(AuthService::Passkey) {
                    self.clear_entry();
                    self.show_passkey(host);
                }
            }
            AuthEvent::WebLogin {
                sequence,
                button,
                message,
                url,
                code,
            } => {
                self.next_request();
                self.web_offer = Some(WebOffer {
                    sequence: *sequence,
                    button: button.clone(),
                    message: message.clone(),
                    url: url.clone(),
                    code: code.clone(),
                });
                self.web_dialog = false;
                self.effects.push(Effect::Trace(
                    "lock auth offer service=web-login".to_owned(),
                ));
                self.leave_missing_offer(host);
            }
            // Nothing of it reaches a user who did not choose it.
            AuthEvent::Info { text } if self.beside.is_some() => {
                self.queue_message(host, SERVICE, Some(text.clone()), MessageKind::Info, false);
            }
            AuthEvent::Problem { text } => {
                self.web_problem = true;
                self.queue_priority_message(
                    host,
                    SERVICE,
                    Some(text.clone()),
                    MessageKind::Error,
                    false,
                );
            }
            // There is no web login, or its time passed
            // (authServicesSSSDSwitchable.js resets softly for a new one,
            // if it is the mechanism in use). A passkey or a smart card beside
            // it stays.
            AuthEvent::Unavailable => {
                let expired = self.web_offer.take().is_some();
                if self.passkey_offer.is_none() && self.smartcard_offer.is_none() {
                    self.web_waiting = false;
                }
                if self.beside != Some(SERVICE) {
                    self.leave_missing_offer(host);
                } else if expired {
                    self.soft_restart(host);
                } else {
                    self.leave_beside(host);
                }
            }
            _ => {}
        }
    }

    /// The passkey or the smart card is the chosen mechanism and the new
    /// request has none.
    fn leave_missing_offer(&mut self, host: &dyn Host) {
        let missing = match self.beside {
            Some(AuthService::Passkey) => self.passkey_offer.is_none(),
            Some(AuthService::SssdSmartcard) => self.smartcard_offer.is_none(),
            _ => false,
        };
        if missing {
            self.leave_beside(host);
        }
    }

    /// Web login's conversation ended without unlocking. A failure the user waits on
    /// starts verification over once its message is read; otherwise the
    /// prompt goes on without it until the next begin.
    fn web_login_denied(&mut self, host: &dyn Host) {
        self.web = None;
        self.web_offer = None;
        self.passkey_offer = None;
        self.smartcard_offer = None;
        self.web_waiting = false;
        if std::mem::take(&mut self.web_problem) && self.beside.is_some() {
            self.reset_after_messages();
        } else if !self.ready_reset && self.reset_wait.is_none() {
            self.leave_beside(host);
        }
        self.flush(host);
    }

    /// A command result. Returns whether it was one of this machine's
    /// requests (answers' own "queued" results are not).
    pub fn result(&mut self, host: &dyn Host, id: u64, applied: bool) -> bool {
        if self.legacy_pending == Some(id) {
            self.legacy_result(host, id, applied);
            self.flush(host);
            return true;
        }
        if let Some(index) = self.retiring.iter().position(|r| *r == id) {
            self.retiring.swap_remove(index);
            if self.retiring.is_empty() && self.begin_wanted {
                self.start_services(host);
            }
            self.flush(host);
            return true;
        }
        let service = if self.password == Some(id) {
            self.selected
        } else if self.fingerprint == Some(id) {
            AuthService::Fingerprint
        } else if self.web == Some(id) {
            AuthService::WebLogin
        } else {
            return false;
        };
        self.effects.push(Effect::Trace(format!(
            "lock auth result service={} request={id} applied={applied}",
            service_name(service)
        )));
        if applied {
            // `_onVerificationComplete`: wait for the unlocked snapshot.
            self.status = Status::Succeeded;
            let others = [
                self.password.take(),
                self.fingerprint.take(),
                self.web.take(),
            ];
            self.retiring
                .extend(others.into_iter().flatten().filter(|other| *other != id));
            self.query = None;
            self.drop_waiters();
            self.sensitive = false;
            self.flush(host);
            return true;
        }
        if service == AuthService::WebLogin {
            self.web_login_denied(host);
            return true;
        }
        // A Denied after a Problem is a failure; without one it was a
        // cancellation (ours, the lock's, the other service winning, or a
        // busy refusal), and after Unavailable the service is simply gone.
        let (problem, unavailable) = match service {
            AuthService::Password
            | AuthService::Smartcard
            | AuthService::WebLogin
            | AuthService::Passkey
            | AuthService::SssdSmartcard => {
                self.password = None;
                self.query = None;
                self.deferred = None;
                self.ready_answer = None;
                // Whatever the PIN check found, it is over.
                self.smartcard_in_progress = false;
                (std::mem::take(&mut self.password_problem), self.legacy)
            }
            AuthService::Fingerprint => {
                self.fingerprint = None;
                self.fingerprint_ready_wait = None;
                (
                    std::mem::take(&mut self.fingerprint_problem),
                    self.fingerprint_unavailable,
                )
            }
        };
        // Only on the card's own result: fingerprint may end between the
        // card's Unavailable and its Denied, while the card still retires.
        if matches!(service, AuthService::Smartcard | AuthService::Passkey)
            && std::mem::take(&mut self.selected_unavailable)
        {
            // No key for the passkey, or no card service here (sssd refused it, the setting went off):
            // GNOME leaves such a prompt dead until another mechanism is
            // chosen; take the password, which always works, and say so.
            // The menu still offers the card or the passkey.
            self.use_mechanism(AuthService::Password);
            self.soft_restart(host);
            self.queue_priority_message(
                host,
                service,
                Some(
                    match service {
                        AuthService::Passkey => PASSKEY_MISSING,
                        _ => SMARTCARD_FAILED,
                    }
                    .to_owned(),
                ),
                MessageKind::Error,
                false,
            );
            self.flush(host);
            return true;
        }
        // `_onConversationStopped` filters the service's messages.
        self.filter_service_messages(host, service, MessageKind::Error);
        if problem && !unavailable {
            self.verification_failed(host, service);
        } else if !self.legacy
            && self.password.is_none()
            && self.fingerprint.is_none()
            && self.reset_wait.is_none()
            && !self.ready_reset
            && self.restart_wait.is_none()
        {
            // Nothing of this cycle runs any more and nothing will restart
            // it (the compositor cancelled on a lock-epoch change such as
            // suspend or origin loss, refused while a helper retires, or
            // stopped the password conversation without a Problem while
            // fingerprint still ran, and fingerprint then ended without
            // one or as unavailable): begin again after a backoff rather
            // than leave a dead prompt, as GNOME retries a stopped
            // conversation (userVerifier.js `_onConversationStopped`).
            // Only the single-password fallback has no conversation to
            // begin. A service that lost to the other is still current
            // here, so a win never restarts. An answer held for this
            // cycle is dropped: the next conversation never replays what
            // was typed for a cancelled one (the stale-attempt rule of the single-password
            // `Unlock`, which is denied and never resubmitted).
            self.preemptive_answer = None;
            let token = self.token();
            self.restart_wait = Some(token);
            self.effects.push(Effect::Timer {
                token,
                ms: RESTART_BACKOFF_MS,
            });
        }
        self.flush(host);
        true
    }

    /// A timer from [`Effect::Timer`] fired.
    pub fn timeout(&mut self, host: &dyn Host, token: u64) {
        if self.queue_timer == Some(token) {
            self.queue_timer = None;
            if self.queue.len() > 1 {
                self.queue.pop_front();
                self.queue_message_timeout(host);
            } else {
                self.finish_message_queue();
            }
        } else if self.reset_wait == Some(token) {
            self.reset_wait = None;
            self.ready_reset = true;
        } else if self.restart_wait == Some(token) {
            self.restart_wait = None;
            if self.status != Status::Succeeded
                && self.password.is_none()
                && self.fingerprint.is_none()
                && !self.begin_wanted
            {
                self.soft_restart(host);
            }
        } else if self.fingerprint_ready_wait == Some(token) {
            self.set_fingerprint_ready(true);
        } else if self.stall == Some(token) {
            self.stall = None;
            if self.stalled() {
                self.recover_stall(host);
            }
        }
        self.flush(host);
    }

    /// A new control connection replaced the old one: its conversations
    /// and owed results died with it. Local entry is aborted (the prompt's
    /// failure message, nothing sent) and verification begins again once
    /// the connection can carry it ([`AuthMachine::resume`]).
    pub fn reconnected(&mut self, host: &dyn Host) {
        let multiplier = self.multiplier;
        let next_token = self.next_token;
        let entry_has_text = self.entry_has_text;
        let effects = std::mem::take(&mut self.effects);
        *self = Self::new(multiplier);
        self.next_token = next_token;
        self.entry_has_text = entry_has_text;
        self.effects = effects;
        self.clear_entry();
        self.set_sensitive(true);
        self.queue_priority_message(
            host,
            AuthService::Password,
            Some(LEGACY_FAILED.to_owned()),
            MessageKind::Error,
            false,
        );
        self.resume_wanted = true;
        self.flush(host);
    }

    /// Whether [`AuthMachine::resume`] has anything to begin.
    pub fn wants_resume(&self) -> bool {
        self.resume_wanted && self.status != Status::Succeeded
    }

    /// The connection can carry authentication again: begin what a
    /// reconnect or an unsendable begin left waiting.
    pub fn resume(&mut self, host: &dyn Host) {
        if self.wants_resume() {
            self.begin(host);
            self.set_sensitive(true);
        }
        self.flush(host);
    }

    /// The session unlocked: nothing carries over to the next lock.
    pub fn forget(&mut self) {
        let next_token = self.next_token;
        *self = Self::new(self.multiplier);
        self.next_token = next_token;
    }

    fn token(&mut self) -> u64 {
        self.next_token += 1;
        self.next_token
    }

    /// authPrompt.js `updateSensitivity`: a held preemptive answer keeps
    /// the entry insensitive; a sensitive entry takes the focus.
    fn set_sensitive(&mut self, sensitive: bool) {
        if sensitive && self.preemptive_answer.is_some() {
            return;
        }
        // Only the password takes input before its question (authServices.js
        // `RoleProperties` `preemptiveInput`): nothing typed early can
        // become a PIN.
        if sensitive && self.selected != AuthService::Password && self.query.is_none() {
            return;
        }
        self.sensitive = sensitive;
        // Behind web login, the passkey or SSSD's smart card the entry is not
        // there to take it.
        if sensitive && self.beside.is_none() {
            self.effects.push(Effect::Focus);
        }
    }

    fn clear_entry(&mut self) {
        if std::mem::take(&mut self.entry_has_text) {
            self.fade_unless_pending();
        }
        self.effects.push(Effect::ClearEntry);
    }

    fn fade_unless_pending(&mut self) {
        if self.queue.is_empty() {
            self.message = None;
            self.shown = None;
        }
    }

    /// authPrompt.js `reset` (the unlock prompt's form): cancel, clear,
    /// and keep typed text only while preemptive input holds it.
    fn reset(&mut self, host: &dyn Host) {
        let old = self.status;
        self.status = Status::NotVerifying;
        if old != Status::InProgress {
            self.preemptive_answer = None;
        }
        self.step = 0;
        if std::mem::take(&mut self.keypad_answered) {
            self.beside = None;
        }
        self.cancel_conversations(host);
        self.clear_message_queue();
        let reuse = self.preemptive_answer.is_some() || self.preemptive_input;
        self.query = None;
        self.queried = false;
        self.drop_waiters();
        self.fingerprint_unavailable = false;
        if !reuse {
            self.clear_entry();
            self.entry = false;
            self.hinted = false;
        }
        self.secret = true;
        self.hint = self.idle_hint();
        self.ask = None;
        self.loading = false;
    }

    /// Verification continues with `service`: nothing typed or held for
    /// the last conversation goes to the next one.
    fn use_mechanism(&mut self, service: AuthService) {
        self.selected = service;
        self.preemptive_answer = None;
        self.preemptive_input = false;
    }

    /// The entry's name while nothing is asked.
    fn idle_hint(&self) -> String {
        match self.selected {
            AuthService::Smartcard => SMARTCARD_NAME,
            AuthService::Passkey => PASSKEY_NAME,
            _ => DEFAULT_QUESTION,
        }
        .to_owned()
    }

    fn soft_restart(&mut self, host: &dyn Host) {
        self.reset(host);
        self.begin(host);
    }

    fn cancel_conversations(&mut self, host: &dyn Host) {
        let ids: Vec<u64> = [
            self.password.take(),
            self.fingerprint.take(),
            self.web.take(),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !ids.is_empty() {
            let _ = host.cancel();
            self.retiring.extend(ids);
        }
        self.password_problem = false;
        self.fingerprint_problem = false;
        self.web_problem = false;
        self.web_offer = None;
        self.passkey_offer = None;
        self.smartcard_offer = None;
        self.web_dialog = false;
        self.web_waiting = false;
        self.fingerprint_ready_wait = None;
        self.smartcard_in_progress = false;
        self.selected_unavailable = false;
        self.begin_wanted = false;
    }

    /// authServicesLegacy.js `_handleOnConversationStarted`: fingerprint
    /// counts as ready 500 ms after its conversation started. Here the
    /// wait starts with the first scan: the compositor also begins the
    /// service without a reader or enrolled prints and only then says it
    /// is unavailable, where GNOME looked for a reader beforehand.
    fn await_fingerprint_ready(&mut self) {
        if self.fingerprint_ready || self.fingerprint_ready_wait.is_some() {
            return;
        }
        let token = self.token();
        self.fingerprint_ready_wait = Some(token);
        self.effects.push(Effect::Timer {
            token,
            ms: FINGERPRINT_READY_TIMEOUT_MS,
        });
    }

    /// authServicesLegacy.js `_setFingerprintReady`.
    fn set_fingerprint_ready(&mut self, ready: bool) {
        self.fingerprint_ready_wait = None;
        if self.fingerprint_ready != ready {
            self.fingerprint_ready = ready;
            self.effects.push(Effect::Trace(format!(
                "lock auth method service=fingerprint ready={ready}"
            )));
        }
    }

    /// authPrompt.js `begin`; the services start once every cancelled
    /// conversation has retired.
    fn begin(&mut self, host: &dyn Host) {
        if !self.preemptive_input {
            self.set_sensitive(false);
        } else if !self.sensitive {
            // Preemptive input takes the entry: one a held answer shut
            // stays shut only while that answer is still held (a reset
            // that dropped it reopens it).
            self.set_sensitive(true);
        }
        self.status = Status::Verifying;
        self.resume_wanted = false;
        if self.retiring.is_empty() {
            self.start_services(host);
        } else {
            self.begin_wanted = true;
        }
    }

    fn start_services(&mut self, host: &dyn Host) {
        self.begin_wanted = false;
        if !self.legacy {
            let Some(id) = host.begin(self.selected) else {
                self.init_error(host);
                return;
            };
            self.password = Some(id);
            self.trace_begin(self.selected, id);
        } else if self.legacy_pending.is_none() {
            self.set_sensitive(true);
        }
        if host.fingerprint_enabled() && !self.fingerprint_unavailable {
            if let Some(id) = host.begin(AuthService::Fingerprint) {
                self.fingerprint = Some(id);
                self.trace_begin(AuthService::Fingerprint, id);
            }
        } else {
            self.set_fingerprint_ready(false);
        }
        if host.web_login_enabled() {
            self.web = host.begin(AuthService::WebLogin);
            if let Some(id) = self.web {
                self.trace_begin(AuthService::WebLogin, id);
            }
        }
        if self.web.is_none() {
            self.leave_beside(host);
        }
    }

    fn trace_begin(&mut self, service: AuthService, id: u64) {
        self.effects.push(Effect::Trace(format!(
            "lock auth begin service={} request={id}",
            service_name(service)
        )));
    }

    /// userVerifier.js `_reportInitError`. The entry stays usable (what is
    /// submitted is held), and the begin is retried with the connection.
    fn init_error(&mut self, host: &dyn Host) {
        self.status = Status::Failed;
        self.resume_wanted = true;
        self.queue_message(
            host,
            AuthService::Password,
            Some(INIT_ERROR.to_owned()),
            MessageKind::Error,
            false,
        );
        self.set_sensitive(true);
    }

    /// authPrompt.js `_onAskQuestion`.
    fn ask_question(&mut self, host: &dyn Host, sequence: u32, question: &str, secret: bool) {
        if self.queried {
            // `clear()`: the previous answer goes before the next question.
            self.clear_entry();
        }
        self.queried = true;
        self.step += 1;
        self.query = Some(sequence);
        let label = question_label(question);
        self.effects.push(Effect::Trace(format!(
            "lock auth query service={} step={} secret={secret} question={label}",
            service_name(self.selected),
            self.step
        )));
        self.preemptive_input = false;
        if !secret && self.secret {
            // Hidden input is never carried into visible input, nor sent
            // as the answer to a visible question.
            self.preemptive_answer = None;
            self.clear_entry();
        }
        if let Some(answer) = self.preemptive_answer.take() {
            self.query = None;
            self.complete_pending(host, sequence, answer);
            return;
        }
        self.secret = secret;
        // `setQuestion` hides the list, the button and web login.
        self.ask = None;
        self.loading = false;
        self.hint = label;
        self.entry = true;
        self.hinted = true;
        self.set_sensitive(true);
    }

    /// `_completePendingCallback`: answers wait for queued messages.
    fn complete_pending(&mut self, host: &dyn Host, sequence: u32, answer: Zeroizing<String>) {
        let Some(request) = self.password else {
            return;
        };
        if self.queue.is_empty() {
            self.send_answer(host, request, sequence, answer);
        } else {
            self.deferred = Some((request, sequence, answer));
        }
    }

    /// Answer `sequence` of `request`, if that conversation still runs.
    fn send_answer(
        &mut self,
        host: &dyn Host,
        request: u64,
        sequence: u32,
        answer: Zeroizing<String>,
    ) {
        if self.password != Some(request) {
            return;
        }
        if host
            .answer(self.selected, sequence, handed_over(answer))
            .is_some()
        {
            self.smartcard_in_progress = self.selected == AuthService::Smartcard;
            self.effects.push(Effect::Trace(format!(
                "lock auth answer service={} step={}",
                service_name(self.selected),
                self.step
            )));
        }
    }

    /// Password said Unavailable: no conversation (no PAM backend or session
    /// user, or a quarantined helper), so the prompt sends one password with
    /// `Unlock`, as before conversations.
    fn fall_back(&mut self, host: &dyn Host) {
        self.legacy = true;
        self.query = None;
        self.effects
            .push(Effect::Trace("lock auth fallback legacy-unlock".to_owned()));
        self.secret = true;
        self.hint = DEFAULT_QUESTION.to_owned();
        self.preemptive_input = false;
        match self.preemptive_answer.take() {
            Some(answer) => {
                self.status = Status::Verifying;
                self.legacy_submit(host, answer);
            }
            None => self.set_sensitive(true),
        }
    }

    fn legacy_submit(&mut self, host: &dyn Host, password: Zeroizing<String>) {
        if self.legacy_pending.is_some() {
            return;
        }
        self.effects
            .push(Effect::Trace("lock password submitted".to_owned()));
        self.clear_message_queue();
        self.set_sensitive(false);
        match host.unlock(handed_over(password)) {
            Some(id) => self.legacy_pending = Some(id),
            None => self.legacy_failed(host),
        }
    }

    fn legacy_failed(&mut self, host: &dyn Host) {
        self.clear_entry();
        self.set_sensitive(true);
        self.queue_priority_message(
            host,
            AuthService::Password,
            Some(LEGACY_FAILED.to_owned()),
            MessageKind::Error,
            false,
        );
    }

    fn legacy_result(&mut self, host: &dyn Host, id: u64, applied: bool) {
        self.effects.push(Effect::Trace(format!(
            "lock command result applied={applied} request_id={id}"
        )));
        self.legacy_pending = None;
        self.set_sensitive(true);
        if !applied {
            self.effects.push(Effect::ShowPrompt);
            if self.status == Status::NotVerifying {
                self.reset(host);
                self.begin(host);
            }
            self.legacy_failed(host);
            self.effects.push(Effect::WiggleEntry);
        }
    }

    /// authServices.js `_verificationFailed`, then authPrompt.js
    /// `_onVerificationFailed`: clear the entry, reopen it at once for a
    /// password the host may retry (the unlock screen always may), wiggle it
    /// if the selected mechanism was asking, and reset once queued messages
    /// are read: soft to begin again, or for good when the host is done
    /// trying.
    fn verification_failed(&mut self, host: &dyn Host, service: AuthService) {
        self.filter_service_messages(host, service, MessageKind::Error);
        let was_querying = service == self.selected && self.queried;
        if was_querying {
            self.queried = false;
        }
        let retry = host.can_retry();
        self.done_trying = !retry;
        self.status = Status::Verifying;
        self.loading = false;
        self.clear_entry();
        // Only the password retries at once; the smart card waits for its
        // next question.
        let instant = retry && self.selected == AuthService::Password;
        self.preemptive_input = instant;
        if instant {
            self.set_sensitive(true);
        } else {
            self.sensitive = false;
        }
        if was_querying {
            self.effects.push(Effect::WiggleEntry);
        }
        self.reset_after_messages();
    }

    /// Reset once the queued messages are read.
    fn reset_after_messages(&mut self) {
        // `_waitPendingMessages`: at once with nothing queued, else when
        // the queue runs out, at most 10 s.
        if self.reset_wait.is_none() && !self.ready_reset {
            if self.queue.is_empty() {
                self.ready_reset = true;
            } else {
                let token = self.token();
                self.reset_wait = Some(token);
                self.effects.push(Effect::Timer {
                    token,
                    ms: WAIT_PENDING_MESSAGES_MS,
                });
            }
        }
    }

    /// Nothing waits on the queue any more (the conversation it served
    /// ended).
    fn drop_waiters(&mut self) {
        self.deferred = None;
        self.ready_answer = None;
        self.reset_wait = None;
        self.ready_reset = false;
        self.done_trying = false;
        self.restart_wait = None;
    }

    /// Run what the queue released (`no-more-messages`) or found nothing
    /// to wait for: GNOME resolves those promises after the handler that
    /// released them.
    fn flush(&mut self, host: &dyn Host) {
        loop {
            if let Some((request, sequence, answer)) = self.ready_answer.take() {
                self.send_answer(host, request, sequence, answer);
            } else if std::mem::take(&mut self.ready_reset) {
                if self.status != Status::Succeeded {
                    if std::mem::take(&mut self.done_trying) {
                        self.stop(host);
                        self.effects.push(Effect::GiveUp);
                    } else {
                        self.soft_restart(host);
                    }
                }
            } else {
                break;
            }
        }
        self.watch_stall(host);
    }

    /// Whether the entry is shut on a verification that is still owed by
    /// the conversations (not the single-password fallback, which the
    /// compositor bounds itself, nor a finished one).
    fn stalled(&self) -> bool {
        !self.sensitive
            && !self.legacy
            && !self.done_trying
            && matches!(self.status, Status::Verifying | Status::InProgress)
    }

    /// (Re)start the watchdog while [`Self::stalled`]: every input that
    /// reaches the machine (a step, a result, a timer) is progress and
    /// restarts it; an open entry stops it.
    fn watch_stall(&mut self, host: &dyn Host) {
        if !self.stalled() {
            self.stall = None;
            return;
        }
        let Some(ms) = host.stall_reset_ms() else {
            return;
        };
        let token = self.token();
        self.stall = Some(token);
        self.effects.push(Effect::Timer { token, ms });
    }

    /// The watchdog fired: whatever the conversations owe never came (an
    /// answer or a result lost on the way, a conversation that never
    /// asked). Do what Escape and a key do (unlockDialog.js `_onReset`,
    /// then `_ensureAuthPrompt`): cancel, reset and begin again with the
    /// entry open, and say the attempt did not work. A held answer is
    /// dropped, never replayed into the new conversation.
    fn recover_stall(&mut self, host: &dyn Host) {
        self.effects.push(Effect::Trace(
            "lock auth stalled: resetting the prompt".to_owned(),
        ));
        self.preemptive_answer = None;
        self.preemptive_input = false;
        self.reset(host);
        self.begin(host);
        self.set_sensitive(true);
        self.queue_priority_message(
            host,
            AuthService::Password,
            Some(LEGACY_FAILED.to_owned()),
            MessageKind::Error,
            false,
        );
    }

    /// userVerifier.js `_queueMessage`.
    fn queue_message(
        &mut self,
        host: &dyn Host,
        service: AuthService,
        text: Option<String>,
        kind: MessageKind,
        wiggle: bool,
    ) {
        let interval = message_interval_ms(text.as_deref(), self.multiplier);
        self.queue.push_back(Message {
            service,
            text,
            kind,
            wiggle,
            interval,
        });
        self.queue_message_timeout(host);
    }

    /// userVerifier.js `_queueMessageTimeout`: show the head, and once its
    /// wiggle and read time are over, the next.
    fn queue_message_timeout(&mut self, host: &dyn Host) {
        if self.queue_timer.is_some() {
            return;
        }
        let Some(message) = self.queue.front().cloned() else {
            return;
        };
        match message.text.as_deref().filter(|t| !t.is_empty()) {
            Some(text) => {
                self.message = Some((text.to_owned(), message.kind));
                // `_onShowMessage`: a hint or info with nothing else to
                // answer brings the entry for a preemptive answer.
                if message.kind < MessageKind::Error && self.ask.is_none() {
                    self.entry = true;
                }
                self.shown = Some((message.service, message.kind));
                self.effects.push(Effect::Announce(text.to_owned()));
                // What an identity provider says may name the URL or code.
                let traced = if message.service == AuthService::WebLogin {
                    "(web login)"
                } else {
                    text
                };
                self.effects.push(Effect::Trace(format!(
                    "lock auth message type={} text={traced}",
                    message.kind.trace_name()
                )));
            }
            None => {
                self.message = None;
                self.shown = None;
            }
        }
        let wiggle = if message.wiggle && message.text.is_some() {
            self.effects.push(Effect::WiggleMessage);
            host.wiggle_ms()
        } else {
            0
        };
        let token = self.token();
        self.queue_timer = Some(token);
        self.effects.push(Effect::Timer {
            token,
            ms: wiggle + message.interval,
        });
    }

    /// userVerifier.js `_queuePriorityMessage`: drop the service's
    /// lesser messages and duplicates; if that drops the one on screen,
    /// show the new one at once.
    fn queue_priority_message(
        &mut self,
        host: &dyn Host,
        service: AuthService,
        text: Option<String>,
        kind: MessageKind,
        wiggle: bool,
    ) {
        let keep = |m: &Message| (m.service != service || m.kind >= kind) && m.text != text;
        let front_kept = self.queue.front().is_some_and(keep);
        let kept: VecDeque<Message> = self.queue.iter().filter(|m| keep(m)).cloned().collect();
        if !front_kept {
            self.clear_message_queue();
        }
        self.queue = kept;
        self.queue_message(host, service, text, kind, wiggle);
    }

    /// userVerifier.js `_filterServiceMessages`.
    fn filter_service_messages(
        &mut self,
        host: &dyn Host,
        service: AuthService,
        kind: MessageKind,
    ) {
        if self.queue.iter().any(|m| m.service == service) {
            self.queue_priority_message(host, service, None, kind, false);
        }
    }

    fn finish_message_queue(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        self.queue.clear();
        // Only waiters registered by now are released.
        if let Some(answer) = self.deferred.take() {
            self.ready_answer = Some(answer);
        }
        if self.reset_wait.take().is_some() {
            self.ready_reset = true;
        }
    }

    /// userVerifier.js `_clearMessageQueue`.
    fn clear_message_queue(&mut self) {
        self.finish_message_queue();
        self.queue_timer = None;
        self.message = None;
        self.shown = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Begin(AuthService, u64),
        Answer(u32, String),
        Cancel,
        Unlock(String),
    }

    struct Fake {
        calls: RefCell<Vec<Call>>,
        next: Cell<u64>,
        fingerprint: Cell<bool>,
        smartcard: Cell<bool>,
        passkey: Cell<bool>,
        web_login: Cell<bool>,
        sendable: Cell<bool>,
        retry: Cell<bool>,
        stall: Cell<Option<u64>>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                calls: RefCell::default(),
                next: Cell::new(100),
                fingerprint: Cell::new(true),
                smartcard: Cell::new(false),
                passkey: Cell::new(false),
                web_login: Cell::new(false),
                sendable: Cell::new(true),
                retry: Cell::new(true),
                stall: Cell::new(None),
            }
        }
        fn id(&self) -> Option<u64> {
            if !self.sendable.get() {
                return None;
            }
            self.next.set(self.next.get() + 1);
            Some(self.next.get())
        }
        fn take(&self) -> Vec<Call> {
            std::mem::take(&mut self.calls.borrow_mut())
        }
        fn begins(&self) -> Vec<(AuthService, u64)> {
            self.calls
                .borrow()
                .iter()
                .filter_map(|c| match c {
                    Call::Begin(s, id) => Some((*s, *id)),
                    _ => None,
                })
                .collect()
        }
    }

    impl Host for Fake {
        fn begin(&self, service: AuthService) -> Option<u64> {
            let id = self.id()?;
            self.calls.borrow_mut().push(Call::Begin(service, id));
            Some(id)
        }
        fn answer(&self, _: AuthService, sequence: u32, answer: String) -> Option<u64> {
            let id = self.id()?;
            self.calls.borrow_mut().push(Call::Answer(sequence, answer));
            Some(id)
        }
        fn cancel(&self) -> Option<u64> {
            let id = self.id()?;
            self.calls.borrow_mut().push(Call::Cancel);
            Some(id)
        }
        fn unlock(&self, password: String) -> Option<u64> {
            let id = self.id()?;
            self.calls.borrow_mut().push(Call::Unlock(password));
            Some(id)
        }
        fn fingerprint_enabled(&self) -> bool {
            self.fingerprint.get()
        }
        fn smartcard_enabled(&self) -> bool {
            self.smartcard.get()
        }
        fn passkey_enabled(&self) -> bool {
            self.passkey.get()
        }
        fn web_login_enabled(&self) -> bool {
            self.web_login.get()
        }
        fn wiggle_ms(&self) -> u64 {
            390
        }
        fn can_retry(&self) -> bool {
            self.retry.get()
        }
        fn stall_reset_ms(&self) -> Option<u64> {
            self.stall.get()
        }
    }

    const PW: AuthService = AuthService::Password;
    const FP: AuthService = AuthService::Fingerprint;
    const SC: AuthService = AuthService::Smartcard;

    const WEB: AuthService = AuthService::WebLogin;

    fn offer(sequence: u32, button: Option<&str>) -> AuthEvent {
        AuthEvent::WebLogin {
            sequence,
            button: button.map(str::to_owned),
            message: "Log in online".into(),
            url: "https://idp.example/device".into(),
            code: Some("1234-5678".into()),
        }
    }

    /// A prompt asking for the password with web login offered beside it:
    /// (password id, web id).
    fn started_web(m: &mut AuthMachine, host: &Fake, button: Option<&str>) -> (u64, u64) {
        host.fingerprint.set(false);
        host.web_login.set(true);
        m.show_prompt(host, false);
        let begins = host.begins();
        assert_eq!((begins.len(), begins[0].0, begins[1].0), (2, PW, WEB));
        let (pw, web) = (begins[0].1, begins[1].1);
        m.event(host, pw, PW, &query(1, "Password: ", true));
        assert_eq!(m.mechanisms(host), [PW], "no choice before the offer");
        m.event(host, web, WEB, &offer(1, button));
        assert_eq!(m.mechanisms(host), [PW, WEB]);
        assert_eq!(m.selected(), PW);
        assert_eq!(m.view().ask, None, "an offer alone changes nothing");
        host.take();
        m.take_effects();
        (pw, web)
    }

    fn is_dialog(m: &AuthMachine) -> bool {
        matches!(m.view().ask, Some(Ask::WebLogin { .. }))
    }

    #[test]
    fn web_login_shows_beside_the_pending_password_and_unlocks() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, web) = started_web(&mut m, &host, Some("Log In"));
        m.text_changed(true);
        assert!(m.select(&host, WEB));
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        assert!(host.take().is_empty(), "nothing restarts");
        let button = Ask::Button {
            label: "Log In".into(),
        };
        assert_eq!(m.view().ask, Some(button.clone()));
        m.choose(&host, String::new());
        assert!(
            is_dialog(&m) && host.take().is_empty(),
            "the button is local"
        );
        // Cancel: the button, then the password's own question.
        assert!(!m.cancel(&host));
        assert_eq!(m.view().ask, Some(button));
        assert!(!m.cancel(&host));
        assert_eq!((m.selected(), m.view().ask), (PW, None));
        assert!(m.view().sensitive);
        m.submit(&host, "pw".into());
        assert_eq!(host.take(), [Call::Answer(1, "pw".into())]);
        assert!(!m.select(&host, WEB), "an answer is being checked");
        m.event(&host, pw, PW, &query(2, "Code: ", false));
        // A question that comes while web login shows waits behind it.
        m.status = Status::Verifying;
        assert!(m.select(&host, WEB));
        m.choose(&host, String::new());
        m.choose(&host, String::new());
        assert_eq!(host.take(), [Call::Answer(1, String::new())]);
        assert!(m.view().loading && is_dialog(&m) && !m.succeeded());
        m.choose(&host, String::new());
        m.submit(&host, "typed".into());
        assert!(host.take().is_empty(), "Done answers once");
        assert!(m.result(&host, web, true));
        assert!(m.succeeded());
        for trace in traces(&m.take_effects()) {
            assert!(!trace.contains("idp.example") && !trace.contains("1234"));
        }
    }

    const KEY: AuthService = AuthService::Passkey;

    fn passkey(sequence: u32, key_connected: bool, pin_attempts: u32) -> AuthEvent {
        AuthEvent::Passkey {
            sequence,
            key_connected,
            init_instruction: "Insert your passkey".into(),
            pin_prompt: "Security key PIN:".into(),
            pin_attempts,
            touch_instruction: "Touch security key".into(),
        }
    }

    /// A prompt asking for the password with a passkey offered beside it:
    /// (password id, the conversation's id).
    fn started_passkey(m: &mut AuthMachine, host: &Fake, offer: &AuthEvent) -> (u64, u64) {
        host.fingerprint.set(false);
        host.web_login.set(true);
        m.show_prompt(host, false);
        let begins = host.begins();
        let (pw, web) = (begins[0].1, begins[1].1);
        m.event(host, pw, PW, &query(1, "Password: ", true));
        m.event(host, web, KEY, offer);
        assert_eq!(m.mechanisms(host), [PW, KEY]);
        assert_eq!((m.selected(), m.view().ask), (PW, None), "only a choice");
        host.take();
        m.take_effects();
        (pw, web)
    }

    fn instruction(text: &str) -> Option<Ask> {
        Some(Ask::Choices {
            prompt: text.into(),
            choices: Vec::new(),
        })
    }

    #[test]
    fn a_passkey_pin_and_the_typed_password_never_mix() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (_, web) = started_passkey(&mut m, &host, &passkey(1, true, 8));
        m.text_changed(true);
        assert!(m.select(&host, KEY));
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        let view = m.view();
        assert_eq!((view.hint.as_str(), view.ask), ("Security key PIN", None));
        assert!(view.secret && view.sensitive && view.back);
        assert_eq!(m.view().message, None, "8 attempts are no warning");
        // Back while a PIN is typed: the password's own question, empty.
        m.text_changed(true);
        assert!(!m.cancel(&host));
        assert_eq!((m.selected(), m.view().hint.as_str()), (PW, "Password"));
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        assert!(host.take().is_empty(), "nothing restarts");
        assert!(m.select(&host, KEY));
        m.submit(&host, String::new());
        assert!(host.take().is_empty(), "no PIN is no answer");
        m.take_effects();
        m.submit(&host, "4711".into());
        assert_eq!(host.take(), [Call::Answer(1, "4711".into())]);
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        assert_eq!(m.view().ask, instruction("Touch security key"));
        assert!(!m.succeeded());
        // Answered once, by nothing else.
        m.submit(&host, "4711".into());
        m.choose(&host, String::new());
        assert!(host.take().is_empty());
        assert!(m.result(&host, web, true));
        assert!(m.succeeded());
    }

    #[test]
    fn without_its_key_the_passkey_asks_for_it_and_back_starts_over() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, web) = started_passkey(&mut m, &host, &passkey(1, false, 2));
        assert!(m.select(&host, KEY));
        assert_eq!(m.view().ask, instruction("Insert your passkey"));
        assert_eq!(m.view().message, None, "no PIN, no warning");
        m.submit(&host, "4711".into());
        m.choose(&host, String::new());
        assert!(host.take().is_empty(), "nothing to answer");
        assert!(!m.cancel(&host));
        assert_eq!(m.selected(), PW);
        assert_eq!(host.take(), [Call::Cancel]);
        m.result(&host, pw, false);
        m.result(&host, web, false);
        let begins = host.begins();
        assert_eq!((begins[0].0, begins[1].0), (PW, WEB));
        m.event(&host, begins[1].1, KEY, &passkey(1, true, 0));
        assert_eq!(m.selected(), PW, "offered, not taken");
        assert!(m.select(&host, KEY));
        assert_eq!((m.view().ask, m.view().sensitive), (None, true));
    }

    #[test]
    fn a_passkey_warns_of_its_last_three_attempts() {
        for (attempts, warns) in [(0, false), (1, true), (3, true), (4, false)] {
            let host = Fake::new();
            let mut m = AuthMachine::new(1.0);
            started_passkey(&mut m, &host, &passkey(1, true, attempts));
            m.select(&host, KEY);
            let warning = PASSKEY_ATTEMPTS.replace("%d", &attempts.to_string());
            let shown = warns.then_some((warning, MessageKind::Info));
            assert_eq!(m.view().message, shown, "{attempts}");
            m.cancel(&host);
            assert_eq!(m.view().message, None, "it goes with the passkey");
        }
    }

    #[test]
    fn a_failed_passkey_says_so_and_asks_again() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, web) = started_passkey(&mut m, &host, &passkey(1, true, 8));
        m.select(&host, KEY);
        m.submit(&host, "1234".into());
        host.take();
        m.event(&host, web, WEB, &problem("Sorry"));
        m.result(&host, web, false);
        assert!(!m.succeeded() && !m.view().sensitive);
        assert_eq!(
            m.view().message,
            Some(("Sorry".to_owned(), MessageKind::Error))
        );
        for (token, _) in timers(&m.take_effects()) {
            m.timeout(&host, token);
        }
        assert_eq!(host.take(), [Call::Cancel]);
        m.result(&host, pw, false);
        let web = host.begins()[1].1;
        host.take();
        assert_eq!(m.selected(), KEY);
        m.event(&host, web, KEY, &passkey(1, true, 7));
        assert!(m.view().sensitive);
        // Back while it waits for the touch starts over too.
        m.submit(&host, "4711".into());
        host.take();
        assert!(!m.cancel(&host));
        assert_eq!(host.take(), [Call::Cancel]);
    }

    const CARD: AuthService = AuthService::SssdSmartcard;

    fn certificate(sequence: u32, uses_keypad: bool) -> SmartcardCertificate {
        SmartcardCertificate {
            sequence,
            title: format!("Ada {sequence}"),
            subtitle: Some("Signing".into()),
            pin_prompt: format!("PIN {sequence}:"),
            uses_keypad,
        }
    }

    fn cards(certificates: &[SmartcardCertificate]) -> AuthEvent {
        AuthEvent::SssdSmartcard {
            certificates: certificates.to_vec(),
        }
    }

    /// A prompt asking for the password with SSSD's smart card offered beside
    /// it: (password id, the conversation's id).
    fn started_card(
        m: &mut AuthMachine,
        host: &Fake,
        certificates: &[SmartcardCertificate],
    ) -> (u64, u64) {
        host.fingerprint.set(false);
        host.web_login.set(true);
        host.smartcard.set(true);
        m.show_prompt(host, false);
        let begins = host.begins();
        let (pw, web) = (begins[0].1, begins[1].1);
        m.event(host, pw, PW, &query(1, "Password: ", true));
        assert_eq!(m.mechanisms(host), [PW, SC], "GDM's own until the offer");
        m.event(host, web, CARD, &cards(certificates));
        m.event(host, web, WEB, &AuthEvent::Unavailable);
        assert_eq!(m.mechanisms(host), [PW, CARD], "one smart card, SSSD's");
        assert_eq!((m.selected(), m.view().ask), (PW, None), "only a choice");
        host.take();
        m.take_effects();
        (pw, web)
    }

    /// The conversations cancelled by a restart end, and the next ones begin:
    /// the new web login id.
    fn restarted(m: &mut AuthMachine, host: &Fake) -> u64 {
        assert_eq!(host.take(), [Call::Cancel]);
        for id in m.retiring.clone() {
            m.result(host, id, false);
        }
        let begins = host.begins();
        assert_eq!((begins[0].0, begins[1].0), (PW, WEB));
        host.take();
        m.event(host, begins[0].1, PW, &query(1, "Password: ", true));
        begins[1].1
    }

    fn list(sequences: &[u32]) -> Option<Ask> {
        let choices = sequences.iter().map(|s| Choice {
            key: s.to_string(),
            title: format!("Ada {s}"),
            subtitle: Some("Signing".into()),
        });
        Some(Ask::Choices {
            prompt: "Select Identity".into(),
            choices: choices.collect(),
        })
    }

    #[test]
    fn a_smart_card_pin_and_the_typed_password_never_mix() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (_, web) = started_card(&mut m, &host, &[certificate(2, false)]);
        m.text_changed(true);
        assert!(m.select(&host, CARD));
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        let view = m.view();
        assert_eq!((view.hint.as_str(), view.ask), ("PIN 2", None));
        assert!(view.secret && view.sensitive && view.back);
        // Back with a PIN typed: the password's own question, empty.
        m.text_changed(true);
        assert!(!m.cancel(&host));
        assert_eq!((m.selected(), m.view().hint.as_str()), (PW, "Password"));
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        assert!(host.take().is_empty(), "nothing restarts");
        assert!(m.select(&host, CARD));
        m.submit(&host, String::new());
        assert!(host.take().is_empty(), "no PIN is no answer");
        m.submit(&host, "4711".into());
        assert_eq!(host.take(), [Call::Answer(2, "4711".into())]);
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        assert!(!m.view().sensitive && !m.succeeded(), "being checked");
        m.submit(&host, "4711".into());
        m.choose(&host, "2".into());
        assert!(host.take().is_empty(), "answered once");
        assert!(m.result(&host, web, true));
        assert!(m.succeeded());
        for trace in traces(&m.take_effects()) {
            assert!(!trace.contains("Ada") && !trace.contains("4711"));
        }
    }

    #[test]
    fn a_certificate_is_chosen_from_the_list_and_back_returns_to_it() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let two = [certificate(2, false), certificate(3, false)];
        started_card(&mut m, &host, &two);
        assert!(m.select(&host, CARD));
        assert_eq!(m.view().ask, list(&[2, 3]));
        m.submit(&host, "4711".into());
        m.choose(&host, "4".into());
        assert_eq!(m.view().ask, list(&[2, 3]), "neither chooses one");
        m.choose(&host, "3".into());
        assert_eq!((m.view().ask, m.view().hint.as_str()), (None, "PIN 3"));
        m.text_changed(true);
        m.take_effects();
        assert!(!m.cancel(&host));
        assert_eq!(m.view().ask, list(&[2, 3]));
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        assert!(!m.cancel(&host));
        assert_eq!(m.selected(), PW);
        m.select(&host, CARD);
        m.choose(&host, "3".into());
        assert!(host.take().is_empty(), "choosing is local");
        m.submit(&host, "4711".into());
        assert_eq!(host.take(), [Call::Answer(3, "4711".into())]);
        // Back while the PIN is checked starts over, on the card.
        assert!(!m.cancel(&host));
        let web = restarted(&mut m, &host);
        assert_eq!(m.selected(), CARD);
        m.event(&host, web, CARD, &cards(&two));
        assert_eq!(m.view().ask, list(&[2, 3]));
    }

    #[test]
    fn a_failed_smart_card_says_so_and_asks_again() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (_, web) = started_card(&mut m, &host, &[certificate(2, false)]);
        m.select(&host, CARD);
        m.submit(&host, "1234".into());
        host.take();
        m.event(&host, web, WEB, &problem("Sorry"));
        m.result(&host, web, false);
        assert!(!m.succeeded() && !m.view().sensitive);
        let sorry = Some(("Sorry".to_owned(), MessageKind::Error));
        assert_eq!(m.view().message, sorry);
        for (token, _) in timers(&m.take_effects()) {
            m.timeout(&host, token);
        }
        let web = restarted(&mut m, &host);
        m.event(&host, web, CARD, &cards(&[certificate(2, false)]));
        assert_eq!(m.view().hint, "PIN 2");
        assert!(m.view().sensitive);
    }

    /// The instruction alone, the reply at once, and never a second one by
    /// itself: not on Back, not after a failure, not when the password's
    /// conversation starts everything over.
    #[test]
    fn a_keypad_answers_once_and_does_not_loop() {
        for case in ["back", "failure", "password", "stopped"] {
            let host = Fake::new();
            let mut m = AuthMachine::new(1.0);
            let keypad = [certificate(2, true)];
            let (pw, web) = started_card(&mut m, &host, &keypad);
            m.select(&host, CARD);
            assert_eq!(host.take(), [Call::Answer(2, String::new())], "{case}");
            assert_eq!(m.view().ask, instruction("PIN 2:"));
            m.submit(&host, "4711".into());
            m.choose(&host, String::new());
            assert!(host.take().is_empty(), "answered once");
            m.take_effects();
            match case {
                "back" => assert!(!m.cancel(&host)),
                "failure" => {
                    m.event(&host, web, WEB, &problem("Sorry"));
                    m.result(&host, web, false);
                }
                "password" => {
                    m.event(&host, pw, PW, &problem("Sorry"));
                    m.result(&host, pw, false);
                }
                // Both without a failure, as when the machine slept.
                _ => {
                    m.result(&host, pw, false);
                    m.result(&host, web, false);
                }
            }
            for (token, _) in timers(&m.take_effects()) {
                m.timeout(&host, token);
            }
            for id in m.retiring.clone() {
                m.result(&host, id, false);
            }
            assert_eq!(m.selected(), PW, "{case}");
            let begins = host.begins();
            let web = begins.iter().rev().find(|(s, _)| *s == WEB).unwrap().1;
            host.take();
            m.event(&host, web, CARD, &cards(&keypad));
            assert!(host.take().is_empty(), "{case}: replied by itself");
            assert!(m.select(&host, CARD), "{case}: offered again");
            assert_eq!(host.take(), [Call::Answer(2, String::new())]);
        }
    }

    #[test]
    fn a_keypad_certificate_of_several_is_answered_when_chosen() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let two = [certificate(2, false), certificate(3, true)];
        started_card(&mut m, &host, &two);
        m.select(&host, CARD);
        assert!(host.take().is_empty());
        m.choose(&host, "3".into());
        assert_eq!(host.take(), [Call::Answer(3, String::new())]);
        assert_eq!(m.view().ask, instruction("PIN 3:"));
        assert!(!m.cancel(&host));
        assert_eq!(m.selected(), PW);
        restarted(&mut m, &host);
    }

    #[test]
    fn a_card_change_restarts_only_the_chosen_sssd_smart_card() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        started_card(&mut m, &host, &[]);
        m.text_changed(true);
        m.smartcard_changed(&host, true);
        assert!(host.take().is_empty(), "only offered: left alone");
        assert!(!m.take_effects().contains(&Effect::ClearEntry));
        // The offer is older than the card: choosing it asks anew.
        assert!(m.select(&host, CARD));
        let web = restarted(&mut m, &host);
        m.event(&host, web, CARD, &cards(&[]));
        assert_eq!(m.view().ask, instruction("Insert Smartcard"));
        m.choose(&host, String::new());
        m.submit(&host, "4711".into());
        assert!(host.take().is_empty(), "nothing to answer");
        m.smartcard_changed(&host, true);
        let web = restarted(&mut m, &host);
        assert_eq!(m.selected(), CARD);
        m.event(&host, web, CARD, &cards(&[certificate(2, false)]));
        assert_eq!(m.view().hint, "PIN 2");
        m.submit(&host, "4711".into());
        host.take();
        m.smartcard_changed(&host, true);
        assert!(host.take().is_empty(), "its PIN is being checked");
        m.smartcard_changed(&host, false);
        let web = restarted(&mut m, &host);
        assert_eq!(m.selected(), CARD);
        // A lone keypad answers again for a card put in again.
        m.event(&host, web, CARD, &cards(&[certificate(2, true)]));
        assert_eq!(host.take(), [Call::Answer(2, String::new())]);
        m.smartcard_changed(&host, false);
        let web = restarted(&mut m, &host);
        m.event(&host, web, CARD, &cards(&[]));
        assert_eq!(m.view().ask, instruction("Insert Smartcard"));
    }

    /// GDM's own smart card in use when SSSD's is offered: nothing switches,
    /// nothing restarts, and there is still one smart card to choose.
    #[test]
    fn an_offer_never_takes_the_prompt_from_gdms_smart_card() {
        let host = Fake::new();
        host.fingerprint.set(false);
        host.web_login.set(true);
        host.smartcard.set(true);
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, false);
        assert!(m.select(&host, SC));
        for (_, id) in host.begins() {
            m.result(&host, id, false);
        }
        let sc = m.password.expect("the smart card's conversation");
        let web = m.web.expect("web login runs beside it");
        assert_eq!(host.begins()[2..], [(SC, sc), (WEB, web)]);
        host.take();
        m.event(&host, web, CARD, &cards(&[certificate(2, false)]));
        m.event(&host, web, WEB, &AuthEvent::Unavailable);
        assert_eq!((m.selected(), m.mechanisms(&host)), (SC, vec![PW, SC]));
        assert!(host.take().is_empty());
        m.event(&host, sc, SC, &query(1, "PIN:", true));
        m.submit(&host, "4711".into());
        assert_eq!(host.take(), [Call::Answer(1, "4711".into())]);
    }

    /// The three share one request: answering one uses up the others.
    #[test]
    fn a_smart_card_is_a_choice_until_one_mechanism_is_answered() {
        for answered in [CARD, KEY, WEB] {
            let host = Fake::new();
            let mut m = AuthMachine::new(1.0);
            let (_, web) = started_card(&mut m, &host, &[certificate(2, false)]);
            m.event(&host, web, CARD, &cards(&[certificate(2, false)]));
            m.event(&host, web, KEY, &passkey(1, true, 8));
            m.event(&host, web, WEB, &offer(1, None));
            assert_eq!(m.mechanisms(&host), [PW, CARD, KEY, WEB]);
            assert!(m.select(&host, answered));
            if answered == WEB {
                m.choose(&host, String::new());
            } else {
                m.submit(&host, "4711".into());
            }
            assert_eq!(host.take().len(), 1);
            let left = m.mechanisms(&host);
            let others = [CARD, KEY, WEB].into_iter().filter(|s| *s != answered);
            assert!(left.contains(&answered) && !others.into_iter().any(|s| left.contains(&s)));
        }
    }

    /// Both offers belong to one request: answering one uses up the other,
    /// and web login's time ends web login alone.
    #[test]
    fn a_passkey_and_a_web_login_are_both_choices_until_one_is_answered() {
        let both = |host: &Fake| {
            let mut m = AuthMachine::new(1.0);
            let (_, web) = started_passkey(&mut m, host, &passkey(1, true, 8));
            m.event(host, web, WEB, &offer(1, None));
            assert_eq!(m.mechanisms(host), [PW, KEY, WEB]);
            (m, web)
        };
        let host = Fake::new();
        let (mut m, web) = both(&host);
        m.select(&host, WEB);
        assert!(is_dialog(&m));
        assert!(m.select(&host, KEY) && !is_dialog(&m));
        m.event(&host, web, WEB, &AuthEvent::Unavailable);
        assert_eq!((m.selected(), m.view().sensitive), (KEY, true));
        assert_eq!(m.mechanisms(&host), [PW, KEY]);
        m.submit(&host, "4711".into());
        assert_eq!(host.take(), [Call::Answer(1, "4711".into())]);

        let host = Fake::new();
        let (mut m, _) = both(&host);
        m.select(&host, KEY);
        m.submit(&host, "4711".into());
        assert_eq!(m.mechanisms(&host), [PW, KEY]);

        let host = Fake::new();
        let (mut m, _) = both(&host);
        m.select(&host, WEB);
        m.choose(&host, String::new());
        assert_eq!(m.mechanisms(&host), [PW, WEB]);
    }

    /// A new request without the mechanism in use goes back to the password.
    #[test]
    fn a_mechanism_the_next_request_lacks_gives_the_prompt_back() {
        for (chosen, first, next) in [
            (KEY, passkey(1, true, 8), vec![(WEB, offer(1, None))]),
            (
                WEB,
                offer(1, None),
                vec![(KEY, passkey(1, true, 8)), (WEB, AuthEvent::Unavailable)],
            ),
        ] {
            let host = Fake::new();
            host.fingerprint.set(false);
            host.web_login.set(true);
            let mut m = AuthMachine::new(1.0);
            m.show_prompt(&host, false);
            let begins = host.begins();
            m.event(&host, begins[1].1, chosen, &first);
            assert!(m.select(&host, chosen));
            m.restart(&host);
            host.take();
            m.result(&host, begins[0].1, false);
            m.result(&host, begins[1].1, false);
            let web = host.begins()[1].1;
            assert_eq!(m.selected(), chosen);
            for (service, event) in &next {
                m.event(&host, web, *service, event);
            }
            assert_eq!(m.selected(), PW, "{chosen:?}");
        }
    }

    #[test]
    fn a_failed_web_login_stays_locked_says_so_and_starts_over() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, web) = started_web(&mut m, &host, None);
        m.select(&host, WEB);
        assert!(is_dialog(&m), "no button: the dialog at once");
        m.choose(&host, String::new());
        host.take();
        m.event(
            &host,
            web,
            WEB,
            &problem("It failed at https://idp.example"),
        );
        m.result(&host, web, false);
        assert!(!m.succeeded());
        assert!(m.view().message.is_some() && !m.view().sensitive);
        let effects = m.take_effects();
        assert!(!traces(&effects).iter().any(|t| t.contains("idp.example")));
        for (token, _) in timers(&effects) {
            m.timeout(&host, token);
        }
        assert_eq!(host.take(), [Call::Cancel], "the password's retires first");
        m.result(&host, pw, false);
        let begins = host.begins();
        assert_eq!((begins[0].0, begins[1].0), (PW, WEB));
        // Web login is still the choice, and its new offer shows.
        assert_eq!(m.selected(), WEB);
        m.event(&host, web, WEB, &offer(2, None));
        assert_eq!(m.view().ask, None, "the old conversation's offer");
        m.event(&host, begins[1].1, WEB, &offer(1, None));
        assert!(is_dialog(&m) && !m.view().loading);
        // Without a button Cancel goes straight back to the password.
        assert!(!m.cancel(&host));
        assert_eq!(m.selected(), PW);
    }

    #[test]
    fn an_unavailable_web_login_never_shows_nor_disturbs_the_password() {
        let host = Fake::new();
        host.fingerprint.set(false);
        host.web_login.set(true);
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, false);
        let begins = host.begins();
        host.take();
        m.event(&host, begins[0].1, PW, &query(1, "Password: ", true));
        m.event(&host, begins[1].1, WEB, &AuthEvent::Unavailable);
        m.result(&host, begins[1].1, false);
        assert_eq!(m.mechanisms(&host), [PW]);
        assert!(!m.select(&host, WEB));
        assert_eq!(m.view().message, None);
        assert!(host.take().is_empty(), "no Cancel, no begin");
        m.submit(&host, "pw".into());
        assert_eq!(host.take(), [Call::Answer(1, "pw".into())]);
    }

    #[test]
    fn an_expired_offer_is_withdrawn_or_replaced_when_in_use() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (_, web) = started_web(&mut m, &host, Some("Log In"));
        m.event(&host, web, WEB, &AuthEvent::Unavailable);
        assert_eq!(m.mechanisms(&host), [PW]);
        assert!(host.take().is_empty(), "the password goes on");

        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, web) = started_web(&mut m, &host, Some("Log In"));
        m.select(&host, WEB);
        m.event(&host, web, WEB, &AuthEvent::Unavailable);
        assert_eq!(host.take(), [Call::Cancel]);
        m.choose(&host, String::new());
        assert!(host.take().is_empty(), "nothing to answer");
        m.result(&host, pw, false);
        m.result(&host, web, false);
        let begins = host.begins();
        m.event(&host, begins[1].1, WEB, &offer(1, Some("Log In")));
        assert!(matches!(m.view().ask, Some(Ask::Button { .. })));
        // Escape while Done waits starts over; the clock ends the choice.
        m.choose(&host, String::new());
        m.choose(&host, String::new());
        host.take();
        assert!(!m.cancel(&host));
        assert_eq!(host.take(), [Call::Cancel]);
        assert_eq!(m.selected(), WEB);
        m.stop(&host);
        assert_eq!(m.selected(), PW);
    }

    fn query(sequence: u32, question: &str, secret: bool) -> AuthEvent {
        AuthEvent::Query {
            sequence,
            question: question.into(),
            secret,
        }
    }
    fn problem(text: &str) -> AuthEvent {
        AuthEvent::Problem { text: text.into() }
    }
    fn info(text: &str) -> AuthEvent {
        AuthEvent::Info { text: text.into() }
    }

    /// A shown prompt; returns (password id, fingerprint id).
    fn started(m: &mut AuthMachine, host: &Fake) -> (u64, u64) {
        m.show_prompt(host, false);
        let begins = host.begins();
        host.take();
        assert_eq!(begins.len(), 2);
        (begins[0].1, begins[1].1)
    }

    fn timers(effects: &[Effect]) -> Vec<(u64, u64)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Timer { token, ms } => Some((*token, *ms)),
                _ => None,
            })
            .collect()
    }

    fn traces(effects: &[Effect]) -> Vec<String> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Trace(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn questions_are_normalised_like_auth_prompt() {
        assert_eq!(question_label("Password:"), "Password");
        assert_eq!(question_label("Password: "), "Password");
        assert_eq!(question_label("Verification code: "), "Verification code");
        assert_eq!(question_label("  PIN：  "), "PIN");
        assert_eq!(question_label("Token::"), "Token:");
        assert_eq!(question_label(" Say the word "), "Say the word");
        assert_eq!(question_label("Mot de passe :"), "Mot de passe");
    }

    #[test]
    fn fingerprint_hint_follows_reader_type() {
        assert_eq!(fingerprint_hint(true), "(or swipe finger across reader)");
        assert_eq!(fingerprint_hint(false), "(or place finger on reader)");
    }

    #[test]
    fn message_read_time_is_48_ms_a_char_at_least_2_s() {
        assert_eq!(message_interval_ms(None, 1.0), 0);
        assert_eq!(message_interval_ms(Some(""), 1.0), 0);
        assert_eq!(message_interval_ms(Some("short"), 1.0), 2000);
        let long = "x".repeat(50);
        assert_eq!(message_interval_ms(Some(&long), 1.0), 2400);
        assert_eq!(message_interval_ms(Some(&long), 2.0), 4800);
        // UTF-16 code units, as JavaScript counts them.
        assert_eq!(message_interval_ms(Some(&"😀".repeat(25)), 1.0), 2400);
        assert_eq!(parse_message_multiplier(Some("0.5")), 0.5);
        assert_eq!(parse_message_multiplier(Some("-1")), 1.0);
        assert_eq!(parse_message_multiplier(None), 1.0);
    }

    #[test]
    fn showing_the_prompt_begins_both_services_once() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, false);
        assert_eq!(host.begins(), vec![(PW, 101), (FP, 102)]);
        let t = traces(&m.take_effects());
        assert!(t.contains(&"lock auth begin service=password request=101".to_owned()));
        assert!(t.contains(&"lock auth begin service=fingerprint request=102".to_owned()));
        m.show_prompt(&host, false);
        assert_eq!(host.begins().len(), 2, "an existing conversation is kept");
        assert!(m.view().sensitive);
    }

    /// A prompt whose smart-card conversation runs beside fingerprint:
    /// its request id.
    fn started_smartcard(m: &mut AuthMachine, host: &Fake) -> u64 {
        host.smartcard.set(true);
        let (pw, fp) = started(m, host);
        m.event(host, pw, PW, &query(1, "Password:", true));
        assert!(m.select(host, SC), "the smart card can be chosen");
        m.result(host, pw, false);
        m.result(host, fp, false);
        let begins = host.begins();
        assert_eq!(
            begins[begins.len() - 2..]
                .iter()
                .map(|b| b.0)
                .collect::<Vec<_>>(),
            [SC, FP],
            "the smart card replaces the password, beside fingerprint"
        );
        host.take();
        m.take_effects();
        begins[begins.len() - 2].1
    }

    #[test]
    fn the_smart_card_is_offered_only_when_enabled_and_never_without_conversations() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        assert_eq!(m.mechanisms(&host), [PW]);
        let (pw, _) = started(&mut m, &host);
        host.take();
        assert!(!m.select(&host, SC), "a disabled mechanism is refused");
        assert!(!m.select(&host, FP), "fingerprint is not a choice");
        assert!(host.take().is_empty());
        host.smartcard.set(true);
        assert_eq!(m.mechanisms(&host), [PW, SC]);
        assert!(!m.select(&host, PW), "already the mechanism");
        // The single-password fallback has no smart-card service either.
        m.event(&host, pw, PW, &AuthEvent::Unavailable);
        assert_eq!(m.mechanisms(&host), [PW]);
        assert!(!m.select(&host, SC));
    }

    #[test]
    fn choosing_the_smart_card_restarts_with_it_and_carries_no_typed_password() {
        let host = Fake::new();
        host.smartcard.set(true);
        let mut m = AuthMachine::new(1.0);
        // A key lifted the curtain and more of the password was typed.
        m.show_prompt(&host, true);
        m.text_changed(true);
        let (pw, fp) = (101, 102);
        host.take();
        m.take_effects();
        assert!(m.select(&host, SC));
        assert_eq!(m.selected(), SC);
        assert_eq!(host.take(), [Call::Cancel]);
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        // The entry stays shut, and is not named for a password, until the
        // card's service asks.
        let v = m.view();
        assert_eq!((v.sensitive, v.hint.as_str()), (false, SMARTCARD_NAME));
        m.submit(&host, "hunter2".into());
        m.result(&host, pw, false);
        assert!(host.take().is_empty(), "both conversations retire first");
        m.result(&host, fp, false);
        let sc = host.begins()[0];
        assert_eq!(sc.0, SC);
        host.take();
        m.event(&host, sc.1, SC, &query(1, "Enter PIN for Card: ", true));
        assert!(host.take().is_empty(), "no password answers the PIN");
        let v = m.view();
        assert_eq!(
            (v.secret, v.hint.as_str(), v.sensitive, v.back),
            (true, "Enter PIN for Card", true, false)
        );
        // An event of the ended password conversation is ignored.
        m.event(&host, pw, PW, &query(2, "Password:", true));
        assert_eq!(m.view().hint, "Enter PIN for Card");
        m.submit(&host, "4711".into());
        assert_eq!(host.take(), [Call::Answer(1, "4711".into())]);
        let t = traces(&m.take_effects());
        assert!(t.contains(&"lock auth answer service=smartcard step=1".to_owned()));
        assert!(t.iter().all(|t| !t.contains("4711")));
        // While the PIN is checked no other mechanism can be chosen.
        assert!(!m.select(&host, PW));
        assert!(m.result(&host, sc.1, true));
        assert!(m.succeeded());
    }

    /// GDM's choice list before the PIN: what was typed before it answers
    /// neither the list nor the PIN, and the choice answers only the list.
    #[test]
    fn a_certificate_choice_never_answers_the_pin_nor_typed_text_the_list() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let card = started_smartcard(&mut m, &host);
        host.take();
        m.take_effects();
        m.text_changed(true);
        let list = AuthEvent::ChoiceQuery {
            sequence: 1,
            prompt: "Select a certificate".into(),
            choices: vec![
                ("cert-1".into(), "Login".into()),
                ("cert-2".into(), "Signing".into()),
            ],
        };
        // Another service's list, or an old request's, is not shown.
        m.event(&host, card, AuthService::Password, &list);
        m.event(&host, card + 100, AuthService::Smartcard, &list);
        assert_eq!(m.view().ask, None);
        m.event(&host, card, AuthService::Smartcard, &list);
        let effects = m.take_effects();
        assert!(effects.contains(&Effect::ClearEntry));
        assert_eq!(
            traces(&effects),
            ["lock auth ask service=smartcard step=1 kind=choices"]
        );
        let Some(Ask::Choices { prompt, choices }) = m.view().ask else {
            panic!("no list");
        };
        assert_eq!(prompt, "Select a certificate");
        let shown: Vec<_> = choices.iter().map(|c| (&*c.key, &*c.title)).collect();
        assert_eq!(shown, [("cert-1", "Login"), ("cert-2", "Signing")]);
        m.submit(&host, "typed".into());
        assert!(host.take().is_empty(), "the entry does not answer a list");
        m.choose(&host, "cert-2".into());
        m.choose(&host, "cert-1".into());
        m.submit(&host, "early".into());
        assert_eq!(host.take(), [Call::Answer(1, "cert-2".into())]);
        m.event(
            &host,
            card,
            AuthService::Smartcard,
            &query(2, "PIN for Card:", true),
        );
        assert!(host.take().is_empty(), "nothing held answers the PIN");
        let v = m.view();
        assert_eq!((v.ask, v.secret, v.sensitive), (None, true, true));
        m.submit(&host, "4711".into());
        assert_eq!(host.take(), [Call::Answer(2, "4711".into())]);
    }

    #[test]
    fn a_wrong_pin_asks_for_a_pin_again_and_never_for_early_input() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let sc = started_smartcard(&mut m, &host);
        m.event(&host, sc, SC, &query(1, "PIN:", true));
        m.submit(&host, "0000".into());
        host.take();
        m.event(&host, sc, SC, &problem(SMARTCARD_FAILED));
        m.result(&host, sc, false);
        // authPrompt.js `_onVerificationFailed`: only the password allows
        // an instant retry; the card waits for its next question.
        assert!(!m.view().sensitive);
        let e = m.take_effects();
        assert!(e.contains(&Effect::WiggleEntry));
        let wait = e.iter().rev().find_map(|e| match e {
            Effect::Timer { token, ms } if *ms == WAIT_PENDING_MESSAGES_MS => Some(*token),
            _ => None,
        });
        m.timeout(&host, wait.unwrap());
        let fp = m.fingerprint.or(m.retiring.first().copied());
        if let Some(fp) = fp {
            m.result(&host, fp, false);
        }
        assert_eq!(host.begins()[0].0, SC, "the chosen mechanism is kept");
        assert_eq!(m.selected(), SC);
    }

    /// A passkey added on this computer, chosen and waiting for its PIN
    /// question: its request.
    fn started_added_passkey(m: &mut AuthMachine, host: &Fake) -> u64 {
        host.passkey.set(true);
        host.fingerprint.set(false);
        m.show_prompt(host, false);
        let pw = host.begins()[0].1;
        m.event(host, pw, PW, &query(1, "Password:", true));
        assert_eq!(m.mechanisms(host), [PW, KEY]);
        m.text_changed(true);
        assert!(m.select(host, KEY));
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        m.result(host, pw, false);
        if let Some((_, web)) = host.begins().into_iter().find(|b| b.0 == WEB) {
            m.result(host, web, false);
        }
        let begun = host.begins().into_iter().rev().find(|b| b.0 == KEY);
        let (_, key) = begun.expect("it is begun by itself");
        assert_eq!((m.selected(), m.view().hint.as_str()), (KEY, "Passkey"));
        assert!(!m.view().sensitive, "nothing is typed before its question");
        host.take();
        m.take_effects();
        key
    }

    #[test]
    fn an_added_passkey_is_listed_only_where_there_is_one() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, false);
        assert_eq!(m.mechanisms(&host), [PW]);
        assert!(!m.select(&host, KEY));
        host.passkey.set(true);
        assert_eq!(m.mechanisms(&host), [PW, KEY]);
        m.event(&host, host.begins()[0].1, PW, &AuthEvent::Unavailable);
        assert_eq!(m.mechanisms(&host), [PW], "no conversation can run it");
    }

    #[test]
    fn an_added_passkey_asks_its_pin_then_for_a_touch_and_unlocks() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let key = started_added_passkey(&mut m, &host);
        m.event(&host, key, KEY, &query(1, "Please enter the PIN: ", true));
        let view = m.view();
        assert_eq!(view.hint, "Please enter the PIN");
        assert!(view.secret && view.sensitive);
        m.submit(&host, "4711".into());
        assert_eq!(host.take(), [Call::Answer(1, "4711".into())]);
        let touch = AuthEvent::Info {
            text: "Touch your security key".into(),
        };
        m.event(&host, key, KEY, &touch);
        assert_eq!(
            m.view().message,
            Some(("Touch your security key".to_owned(), MessageKind::Info))
        );
        assert!(!m.succeeded());
        assert!(m.result(&host, key, true));
        assert!(m.succeeded());
    }

    #[test]
    fn a_wrong_passkey_pin_asks_again() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let key = started_added_passkey(&mut m, &host);
        m.event(&host, key, KEY, &query(1, "PIN:", true));
        m.submit(&host, "1".into());
        m.event(&host, key, KEY, &problem("no"));
        m.result(&host, key, false);
        for effect in m.take_effects() {
            if let Effect::Timer { token, .. } = effect {
                m.timeout(&host, token);
            }
        }
        assert_eq!(m.selected(), KEY);
        assert_eq!(host.begins().last().unwrap().0, KEY);
    }

    #[test]
    fn without_its_key_an_added_passkey_goes_back_to_the_password() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let key = started_added_passkey(&mut m, &host);
        m.event(&host, key, KEY, &AuthEvent::Unavailable);
        m.result(&host, key, false);
        assert_eq!(m.selected(), PW);
        assert_eq!(host.begins().len(), 1, "no loop");
        assert_eq!(host.begins()[0].0, PW);
        assert_eq!(
            m.view().message,
            Some((PASSKEY_MISSING.to_owned(), MessageKind::Error))
        );
        assert_eq!(m.mechanisms(&host), [PW, KEY], "it can be chosen again");
    }

    #[test]
    fn a_passkey_is_listed_once_and_its_two_kinds_never_mix() {
        // SSSD's takes the name while it is offered and nothing is begun.
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        host.passkey.set(true);
        let (pw, _) = started_passkey(&mut m, &host, &passkey(3, true, 8));
        assert_eq!(m.mechanisms(&host), [PW, KEY]);
        assert!(m.select(&host, KEY));
        assert!(host.take().is_empty(), "SSSD's runs beside the password");
        m.submit(&host, "4711".into());
        assert_eq!(host.take(), [Call::Answer(3, "4711".into())]);
        assert_eq!(m.password, Some(pw));

        // The added one in use keeps it, whatever SSSD offers meanwhile.
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        host.web_login.set(true);
        let key = started_added_passkey(&mut m, &host);
        let web = m.web.unwrap();
        m.event(&host, web, KEY, &passkey(7, true, 8));
        m.event(&host, key, KEY, &query(2, "PIN:", true));
        assert_eq!(m.mechanisms(&host), [PW, KEY]);
        assert_eq!((m.selected(), m.view().ask), (KEY, None));
        m.submit(&host, "4711".into());
        assert_eq!(host.take(), [Call::Answer(2, "4711".into())]);
    }

    #[test]
    fn an_unavailable_smart_card_goes_back_to_the_password_and_does_not_loop() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let sc = started_smartcard(&mut m, &host);
        let fp = m.fingerprint.unwrap();
        m.event(&host, sc, SC, &AuthEvent::Unavailable);
        m.result(&host, sc, false);
        m.result(&host, fp, false);
        assert_eq!(m.selected(), PW);
        assert!(!m.legacy(), "the password conversation is unaffected");
        assert_eq!(
            host.begins().iter().map(|b| b.0).collect::<Vec<_>>(),
            [PW, FP]
        );
        assert_eq!(
            m.view().message,
            Some((SMARTCARD_FAILED.to_owned(), MessageKind::Error))
        );
    }

    #[test]
    fn a_fingerprint_result_never_takes_the_unavailable_cards_fallback() {
        for fingerprint_failed in [false, true] {
            let host = Fake::new();
            let mut m = AuthMachine::new(1.0);
            let sc = started_smartcard(&mut m, &host);
            let fp = m.fingerprint.unwrap();
            m.event(&host, sc, SC, &AuthEvent::Unavailable);
            if fingerprint_failed {
                m.event(&host, fp, FP, &problem("no match"));
            }
            // Fingerprint ends before the card's own result.
            m.result(&host, fp, false);
            assert_eq!(m.selected(), SC, "the card has not retired yet");
            assert!(host.take().is_empty(), "nothing is cancelled or begun");
            assert_ne!(
                m.view().message.map(|(text, _)| text).as_deref(),
                Some(SMARTCARD_FAILED)
            );
            // The card's result is what goes back to the password.
            m.result(&host, sc, false);
            assert_eq!(m.selected(), PW);
            assert_eq!(
                host.begins().iter().map(|b| b.0).collect::<Vec<_>>(),
                [PW, FP]
            );
            assert_eq!(
                m.view().message,
                Some((SMARTCARD_FAILED.to_owned(), MessageKind::Error))
            );
        }
    }

    #[test]
    fn an_insertion_after_a_refused_pin_starts_over() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let sc = started_smartcard(&mut m, &host);
        let fp = m.fingerprint.unwrap();
        m.event(&host, sc, SC, &query(1, "PIN:", true));
        m.submit(&host, "0000".into());
        // Fingerprint's end says nothing about the PIN.
        m.result(&host, fp, false);
        host.take();
        m.smartcard_changed(&host, true);
        assert!(host.take().is_empty(), "the PIN is still being checked");
        m.event(&host, sc, SC, &problem(SMARTCARD_FAILED));
        m.result(&host, sc, false);
        assert!(host.take().is_empty(), "the failure is being read");
        // The check is over: another card starts at once.
        m.smartcard_changed(&host, true);
        assert_eq!(host.begins().first().map(|b| b.0), Some(SC));
    }

    #[test]
    fn a_card_change_restarts_only_a_chosen_smart_card() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        host.smartcard.set(true);
        let (pw, fp) = started(&mut m, &host);
        host.take();
        m.smartcard_changed(&host, true);
        assert!(host.take().is_empty(), "the password prompt is left alone");
        m.select(&host, SC);
        m.result(&host, pw, false);
        m.result(&host, fp, false);
        let sc = host.begins()[0].1;
        host.take();
        m.smartcard_changed(&host, true);
        assert_eq!(host.take(), [Call::Cancel], "an insertion starts over");
        let (sc2, fp2) = {
            m.result(&host, sc, false);
            m.result(&host, m.retiring[0], false);
            let b = host.begins();
            (b[0].1, b[1].1)
        };
        host.take();
        m.event(&host, sc2, SC, &query(1, "PIN:", true));
        m.submit(&host, "4711".into());
        host.take();
        m.smartcard_changed(&host, true);
        assert!(host.take().is_empty(), "the PIN is being checked");
        m.smartcard_changed(&host, false);
        assert_eq!(host.take(), [Call::Cancel], "a removal ends the check");
        // A late success of the cancelled attempt is no verification.
        m.result(&host, sc2, true);
        assert!(!m.succeeded());
        m.result(&host, fp2, false);
        assert_eq!(host.begins()[0].0, SC);
    }

    #[test]
    fn the_clock_forgets_the_chosen_smart_card() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let sc = started_smartcard(&mut m, &host);
        let fp = m.fingerprint.unwrap();
        assert!(m.cancel(&host), "Escape at step 0 brings the clock");
        assert_eq!(m.selected(), PW);
        m.smartcard_changed(&host, true);
        m.result(&host, sc, false);
        m.result(&host, fp, false);
        assert!(host.begins().is_empty(), "nothing runs behind the clock");
        m.show_prompt(&host, false);
        assert_eq!(host.begins()[0].0, PW);
    }

    #[test]
    fn fingerprint_setting_off_begins_password_only() {
        let host = Fake::new();
        host.fingerprint.set(false);
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, false);
        assert_eq!(host.begins(), vec![(PW, 101)]);
    }

    #[test]
    fn steps_count_queries_and_back_shows_from_the_second() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, _) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        let v = m.view();
        assert_eq!(
            (v.secret, v.hint.as_str(), v.back, v.sensitive),
            (true, "Password", false, true)
        );
        assert_eq!(m.prompt_step(), 1);
        m.submit(&host, "hunter2".into());
        assert_eq!(host.take(), vec![Call::Answer(1, "hunter2".into())]);
        assert!(!m.view().sensitive);
        let e = m.take_effects();
        assert!(traces(&e).contains(&"lock auth answer service=password step=1".to_owned()));
        assert!(traces(&e).iter().all(|t| !t.contains("hunter2")));
        m.event(&host, pw, PW, &query(2, "Verification code: ", false));
        let v = m.view();
        assert_eq!(
            (v.secret, v.hint.as_str(), v.back, v.sensitive),
            (false, "Verification code", true, true)
        );
        let e = m.take_effects();
        assert!(
            e.contains(&Effect::ClearEntry),
            "the next question clears the entry"
        );
        assert!(traces(&e).contains(
            &"lock auth query service=password step=2 secret=false question=Verification code"
                .to_owned()
        ));
        m.submit(&host, "123456".into());
        assert_eq!(host.take(), vec![Call::Answer(2, "123456".into())]);
        assert!(m.result(&host, pw, true));
        assert!(!m.view().sensitive);
        assert!(!m.cancel(&host), "verified: nothing to cancel");
        assert!(host.take().is_empty());
    }

    #[test]
    fn back_at_a_later_step_soft_resets_after_retirement() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.submit(&host, "pw".into());
        m.event(&host, pw, PW, &query(2, "PIN:", true));
        host.take();
        assert!(!m.cancel(&host), "step 2 stays on the prompt");
        assert_eq!(
            host.take(),
            vec![Call::Cancel],
            "no begin before retirement"
        );
        assert_eq!(m.prompt_step(), 0);
        assert!(!m.view().back);
        assert_eq!(m.view().hint, "Password");
        // Stale steps of the cancelled conversation are ignored.
        m.event(&host, pw, PW, &query(3, "Other:", false));
        assert_eq!(m.prompt_step(), 0);
        assert!(m.result(&host, pw, false));
        assert!(host.take().is_empty(), "fingerprint still owed");
        assert!(m.result(&host, fp, false));
        assert_eq!(host.begins().len(), 2, "both begin again once retired");
    }

    #[test]
    fn back_or_escape_at_the_first_step_stops_and_returns_to_the_clock() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, _) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        assert!(m.cancel(&host));
        assert_eq!(host.take(), vec![Call::Cancel]);
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        // The clock settling again sends nothing more.
        m.stop(&host);
        assert!(host.take().is_empty());
    }

    #[test]
    fn a_wake_key_then_submit_before_the_query_answers_it_once() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        // `_onKeyPress`: `_showPrompt()` resets and begins, then
        // `startPreemptiveInput(unichar)`; the reset's clearing comes
        // before the wake character is inserted.
        m.show_prompt(&host, true);
        let e = m.take_effects();
        assert!(e.contains(&Effect::ClearEntry));
        assert!(m.view().sensitive, "the wake key's entry takes input");
        let pw = host.begins()[0].1;
        host.take();
        m.text_changed(true); // the wake character
        m.submit(&host, "wake-and-rest".into());
        assert!(host.take().is_empty());
        m.event(&host, pw, PW, &query(1, "Password:", true));
        assert_eq!(host.take(), vec![Call::Answer(1, "wake-and-rest".into())]);
        assert!(
            !m.take_effects().contains(&Effect::ClearEntry),
            "nothing typed is cleared"
        );
        assert!(m.result(&host, pw, true));
    }

    #[test]
    fn a_wake_key_survives_the_first_query() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, true);
        let pw = host.begins()[0].1;
        host.take();
        m.take_effects();
        m.text_changed(true);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        let e = m.take_effects();
        assert!(!e.contains(&Effect::ClearEntry), "the wake character stays");
        assert!(m.view().sensitive);
        m.submit(&host, "wake-and-rest".into());
        assert_eq!(host.take(), vec![Call::Answer(1, "wake-and-rest".into())]);
    }

    /// Text typed after the wake key, not submitted, outlives the start of
    /// the conversation: the first question keeps it, a list never does.
    #[test]
    fn typed_text_stays_for_a_first_question_and_goes_for_a_first_list() {
        let list = AuthEvent::ChoiceQuery {
            sequence: 1,
            prompt: "Select a certificate".into(),
            choices: vec![("cert-1".into(), "Login".into())],
        };
        for (first, cleared) in [(query(1, "Password:", true), false), (list, true)] {
            let host = Fake::new();
            let mut m = AuthMachine::new(1.0);
            m.show_prompt(&host, true);
            let pw = host.begins()[0].1;
            m.text_changed(true); // the wake character
            m.text_changed(true); // and more, before PAM asks
            m.take_effects();
            host.take();
            m.event(&host, pw, PW, &first);
            assert_eq!(
                m.take_effects().contains(&Effect::ClearEntry),
                cleared,
                "{first:?}"
            );
            assert!(host.take().is_empty(), "nothing typed is sent");
            // The question after it starts empty either way.
            m.event(&host, pw, PW, &query(2, "PIN:", true));
            assert!(m.take_effects().contains(&Effect::ClearEntry));
        }
    }

    #[test]
    fn preemptive_answer_goes_to_the_first_query_only() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, true);
        let pw = host.begins()[0].1;
        host.take();
        m.submit(&host, "typed-early".into());
        assert!(host.take().is_empty(), "held until a question");
        assert!(!m.view().sensitive);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        assert_eq!(host.take(), vec![Call::Answer(1, "typed-early".into())]);
        assert!(!m.view().sensitive, "auto-answered: still verifying");
        m.event(&host, pw, PW, &query(2, "Verification code:", false));
        assert!(host.take().is_empty(), "never reused for a later question");
        assert!(m.view().sensitive);
        assert_eq!(m.prompt_step(), 2);
    }

    #[test]
    fn answers_wait_for_queued_messages() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, _) = started(&mut m, &host);
        m.take_effects();
        m.event(&host, pw, PW, &info("Your password expires in 3 days"));
        let e = m.take_effects();
        let (token, ms) = timers(&e)[0];
        assert_eq!(ms, 2000);
        assert_eq!(
            m.view().message,
            Some(("Your password expires in 3 days".into(), MessageKind::Info))
        );
        assert!(e.contains(&Effect::Announce("Your password expires in 3 days".into())));
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.submit(&host, "pw".into());
        assert!(host.take().is_empty());
        m.timeout(&host, token);
        assert_eq!(host.take(), vec![Call::Answer(1, "pw".into())]);
        // The read message stays until the text changes.
        assert!(m.view().message.is_some());
        m.text_changed(true);
        assert_eq!(m.view().message, None);
    }

    #[test]
    fn queued_messages_each_hold_their_read_time_and_problems_jump_in() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.take_effects();
        m.event(&host, fp, FP, &AuthEvent::FingerprintScan { swipe: false });
        let (first, _) = timers(&m.take_effects())[0];
        assert_eq!(
            m.view().message,
            Some(("(or place finger on reader)".into(), MessageKind::Hint))
        );
        m.event(&host, pw, PW, &info("Insert token"));
        assert!(
            timers(&m.take_effects()).is_empty(),
            "waits behind the hint"
        );
        assert_eq!(m.view().message.unwrap().1, MessageKind::Hint);
        m.timeout(&host, first);
        let e = m.take_effects();
        assert_eq!(
            m.view().message,
            Some(("Insert token".into(), MessageKind::Info))
        );
        let (second, _) = timers(&e)[0];
        // A password problem drops the password info on screen at once.
        m.event(&host, pw, PW, &problem("Bad"));
        assert_eq!(m.view().message, Some(("Bad".into(), MessageKind::Error)));
        let (bad, ms) = timers(&m.take_effects())[0];
        assert_eq!(ms, 2000, "a problem holds the queue like any message");
        m.timeout(&host, second);
        assert_eq!(
            m.view().message.unwrap().0,
            "Bad",
            "the stale timer is ignored"
        );
        // Another service's problem queues behind one on screen.
        m.event(&host, fp, FP, &problem("Failed to match fingerprint"));
        assert_eq!(m.view().message.unwrap().0, "Bad");
        assert!(!m.take_effects().contains(&Effect::WiggleMessage));
        // Then shows, wiggling, its read time after the wiggle.
        m.timeout(&host, bad);
        let e = m.take_effects();
        assert!(e.contains(&Effect::WiggleMessage));
        assert_eq!(timers(&e)[0].1, 390 + 2000);
        assert_eq!(
            m.view().message,
            Some(("Failed to match fingerprint".into(), MessageKind::Error))
        );
        // With nothing queued, a fingerprint problem shows at once.
        m.timeout(&host, timers(&e)[0].0);
        m.event(
            &host,
            fp,
            FP,
            &problem("Place your finger on the reader again"),
        );
        let e = m.take_effects();
        assert!(e.contains(&Effect::WiggleMessage));
        assert_eq!(
            m.view().message.unwrap().0,
            "Place your finger on the reader again"
        );
    }

    #[test]
    fn password_failure_wiggles_keeps_the_problem_and_restarts_after_it() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.submit(&host, "wrong".into());
        host.take();
        m.take_effects();
        let sorry = "Sorry, password authentication didn’t work. Please try again.";
        m.event(&host, pw, PW, &problem(sorry));
        let (problem_timer, _) = timers(&m.take_effects())[0];
        assert!(m.result(&host, pw, false));
        let e = m.take_effects();
        assert!(e.contains(&Effect::WiggleEntry));
        assert!(e.contains(&Effect::ClearEntry));
        assert!(e.contains(&Effect::Trace(format!(
            "lock auth result service=password request={pw} applied=false"
        ))));
        assert_eq!(m.view().message, Some((sorry.into(), MessageKind::Error)));
        assert!(m.view().sensitive, "typing may start again at once");
        assert!(
            host.take().is_empty(),
            "no restart while the problem is read"
        );
        // The problem's read time ends: cancel fingerprint, then both
        // begin again after it retired.
        m.timeout(&host, problem_timer);
        assert_eq!(m.view().message, None);
        assert!(
            host.take().is_empty(),
            "the filter's hidden message is next"
        );
        for (token, ms) in timers(&m.take_effects()) {
            assert_eq!(ms, 0);
            m.timeout(&host, token);
        }
        assert_eq!(host.take(), vec![Call::Cancel]);
        assert_eq!(m.view().message, None);
        m.result(&host, fp, false);
        assert_eq!(host.begins().len(), 2);
    }

    #[test]
    fn a_failure_restart_is_bounded_by_ten_seconds() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1000.0);
        let (pw, _) = started(&mut m, &host);
        m.event(&host, pw, PW, &problem("Sorry"));
        m.result(&host, pw, false);
        let e = m.take_effects();
        let wait = timers(&e)
            .into_iter()
            .find(|(_, ms)| *ms == WAIT_PENDING_MESSAGES_MS)
            .unwrap();
        host.take();
        m.timeout(&host, wait.0);
        assert_eq!(host.take(), vec![Call::Cancel]);
    }

    #[test]
    fn a_host_done_trying_gives_up_once_the_problem_is_read() {
        let host = Fake::new();
        host.fingerprint.set(false);
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, false);
        let pw = host.begins()[0].1;
        host.take();
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.submit(&host, "wrong".into());
        host.take();
        m.take_effects();
        m.event(&host, pw, PW, &problem("Sorry"));
        let (problem_timer, _) = timers(&m.take_effects())[0];
        host.retry.set(false);
        assert!(m.result(&host, pw, false));
        let e = m.take_effects();
        assert!(e.contains(&Effect::WiggleEntry));
        assert!(!e.contains(&Effect::GiveUp));
        assert!(!m.view().sensitive, "no retry: the entry stays shut");
        assert_eq!(m.view().message, Some(("Sorry".into(), MessageKind::Error)));
        m.timeout(&host, problem_timer);
        for (token, _) in timers(&m.take_effects()) {
            m.timeout(&host, token);
        }
        let e = m.take_effects();
        assert!(e.contains(&Effect::GiveUp), "{e:?}");
        assert!(host.begins().is_empty(), "never begins again");
        assert_eq!(m.view().message, None);
    }

    #[test]
    fn text_submitted_during_the_failure_wait_answers_the_restart() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.submit(&host, "wrong".into());
        m.event(&host, pw, PW, &problem("Sorry"));
        m.take_effects();
        m.result(&host, pw, false);
        let wait = timers(&m.take_effects())[0].0;
        m.submit(&host, "right".into());
        host.take();
        m.timeout(&host, wait);
        m.result(&host, fp, false);
        let pw2 = host.begins()[0].1;
        host.take();
        m.event(&host, pw2, PW, &query(1, "Password:", true));
        assert_eq!(host.take(), vec![Call::Answer(1, "right".into())]);
    }

    #[test]
    fn denied_without_problem_while_the_other_runs_is_a_cancellation() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        // Fingerprint wins: password is Denied first, no Problem, while
        // fingerprint is still current.
        assert!(m.result(&host, pw, false));
        assert!(host.take().is_empty());
        let e = m.take_effects();
        assert!(!e.contains(&Effect::WiggleEntry));
        assert!(
            timers(&e).is_empty(),
            "no restart while a conversation runs"
        );
        assert!(m.result(&host, fp, true));
        assert!(host.take().is_empty());
        // Likewise a fingerprint Denied without a Problem while password
        // still runs.
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (_, fp) = started(&mut m, &host);
        m.result(&host, fp, false);
        assert!(host.take().is_empty());
        assert!(timers(&m.take_effects()).is_empty());
    }

    #[test]
    fn our_own_cancellation_never_restarts() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        assert!(m.cancel(&host), "step 1: back to the clock");
        assert_eq!(host.take(), vec![Call::Cancel]);
        m.take_effects();
        assert!(m.result(&host, pw, false));
        assert!(m.result(&host, fp, false));
        assert!(host.take().is_empty());
        assert!(timers(&m.take_effects()).is_empty());
    }

    /// Fire every timer the machine asked for, including the ones that
    /// firing starts, until none is left (at most `limit` rounds).
    fn settle(m: &mut AuthMachine, host: &Fake, limit: usize) {
        let mut pending = timers(&m.take_effects());
        for _ in 0..limit {
            if pending.is_empty() {
                return;
            }
            for (token, _) in std::mem::take(&mut pending) {
                m.timeout(host, token);
                pending.extend(timers(&m.take_effects()));
            }
        }
    }

    #[test]
    fn a_password_stop_then_fingerprint_unavailable_never_leaves_a_dead_prompt() {
        // himachal, 2026-12-15: no enrolled prints, so every cycle's
        // fingerprint conversation ends unavailable. The password
        // conversation stopped without a Problem (the compositor cancels
        // when the answer cannot reach the conversation any more) while
        // the fingerprint probe was still current; fingerprint then said
        // unavailable. Nothing was left to restart the prompt: no
        // conversation, no timer, the entry shut, until Escape.
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.submit(&host, "typed".into());
        assert_eq!(host.take(), vec![Call::Answer(1, "typed".into())]);
        assert!(!m.view().sensitive);
        m.take_effects();
        assert!(m.result(&host, pw, false), "stopped, no Problem");
        m.event(&host, fp, FP, &AuthEvent::Unavailable);
        assert!(m.result(&host, fp, false));
        settle(&mut m, &host, 8);
        let services: Vec<AuthService> = host.begins().iter().map(|(s, _)| *s).collect();
        assert_eq!(services, vec![PW, FP], "verification begins again");
        let pw2 = host.begins()[0].1;
        host.take();
        m.event(&host, pw2, PW, &query(1, "Password:", true));
        assert!(m.view().sensitive, "the entry takes input again");
        assert!(host.take().is_empty(), "the stopped answer is not replayed");
    }

    #[test]
    fn an_answer_held_through_a_failure_reopens_the_entry_with_the_restart() {
        // A key lifted the curtain and Enter came before the question:
        // the answer is held and shuts the entry. The conversation fails
        // before asking; the reset drops the held answer, and the entry
        // must not stay shut waiting for a question that may not come.
        let host = Fake::new();
        host.fingerprint.set(false);
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, true);
        let pw = host.begins()[0].1;
        host.take();
        m.submit(&host, "early".into());
        assert!(!m.view().sensitive);
        m.event(&host, pw, PW, &problem("Sorry"));
        assert!(m.result(&host, pw, false));
        settle(&mut m, &host, 8);
        assert_eq!(host.begins().len(), 1, "begins again");
        assert!(m.view().sensitive, "the dropped answer no longer shuts it");
    }

    #[test]
    fn a_prompt_stuck_on_its_conversation_resets_itself() {
        // Whatever the compositor owes never comes (a result or answer
        // lost on the way): the entry stays shut. The watchdog does what
        // Escape and a key did by hand.
        let host = Fake::new();
        host.stall.set(Some(LOCK_STALL_RESET_MS));
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.take_effects();
        m.submit(&host, "typed".into());
        host.take();
        let e = m.take_effects();
        let watch: Vec<(u64, u64)> = timers(&e)
            .into_iter()
            .filter(|(_, ms)| *ms == LOCK_STALL_RESET_MS)
            .collect();
        assert_eq!(watch.len(), 1, "an answer being checked is watched");
        // Nothing arrives: the watchdog fires.
        m.timeout(&host, watch[0].0);
        assert_eq!(host.take(), vec![Call::Cancel]);
        let e = m.take_effects();
        assert!(traces(&e).iter().any(|t| t.contains("stalled")));
        assert!(m.view().sensitive, "the entry is open again");
        assert!(e.contains(&Effect::Focus));
        assert_eq!(
            m.view().message,
            Some((LEGACY_FAILED.into(), MessageKind::Error))
        );
        // The new conversations begin once the cancelled ones retired,
        // and the typed answer is never replayed.
        m.result(&host, pw, false);
        m.result(&host, fp, false);
        assert_eq!(host.begins().len(), 2);
        let pw2 = host.begins()[0].1;
        host.take();
        m.event(&host, pw2, PW, &query(1, "Password:", true));
        assert!(host.take().is_empty());
        assert!(m.view().sensitive);
    }

    #[test]
    fn the_watchdog_never_fires_on_a_conversation_that_progresses() {
        let host = Fake::new();
        host.stall.set(Some(LOCK_STALL_RESET_MS));
        let mut m = AuthMachine::new(1.0);
        let (pw, _) = started(&mut m, &host);
        let begin_watch = timers(&m.take_effects());
        m.event(&host, pw, PW, &query(1, "Password:", true));
        assert!(
            timers(&m.take_effects()).is_empty(),
            "an open entry is not watched"
        );
        m.submit(&host, "right".into());
        let first = timers(&m.take_effects())[0].0;
        m.event(&host, pw, PW, &info("Checking"));
        let e = m.take_effects();
        assert!(
            timers(&e).iter().any(|(_, ms)| *ms == LOCK_STALL_RESET_MS),
            "progress restarts the watch"
        );
        host.take();
        // Stale watches do nothing.
        for (token, _) in begin_watch {
            m.timeout(&host, token);
        }
        m.timeout(&host, first);
        assert!(host.take().is_empty());
        assert!(!m.view().sensitive, "still checking the answer");
        m.take_effects();
        assert!(m.result(&host, pw, true));
        assert!(m.succeeded());
        assert!(
            timers(&m.take_effects()).is_empty(),
            "nothing is watched once verified"
        );
        // Without a watchdog (the login screen) nothing is armed.
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, _) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.submit(&host, "x".into());
        assert!(timers(&m.take_effects()).is_empty());
    }

    #[test]
    fn a_prompt_left_with_no_conversation_restarts_after_a_backoff() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.take_effects();
        // A lock-epoch change cancels both: no Problem for either.
        assert!(m.result(&host, fp, false));
        assert!(timers(&m.take_effects()).is_empty(), "password still runs");
        assert!(m.result(&host, pw, false));
        let e = m.take_effects();
        assert_eq!(timers(&e).len(), 1);
        let (backoff, ms) = timers(&e)[0];
        assert_eq!(ms, RESTART_BACKOFF_MS);
        assert!(host.take().is_empty(), "nothing begins before the backoff");
        m.timeout(&host, backoff);
        let services: Vec<AuthService> = host.begins().iter().map(|(s, _)| *s).collect();
        assert_eq!(services, vec![PW, FP]);
        assert_eq!(m.prompt_step(), 0);
        // A stale backoff after a reset does nothing.
        host.take();
        m.timeout(&host, backoff);
        assert!(host.take().is_empty());
    }

    #[test]
    fn a_cancelled_conversation_never_replays_a_held_answer() {
        let host = Fake::new();
        host.fingerprint.set(false);
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, true);
        let pw = host.begins()[0].1;
        host.take();
        // Typed before PAM asked (e.g. a delay module), then a suspend
        // cancels the conversation: Denied, no Problem, nothing running.
        m.submit(&host, "typed-before-suspend".into());
        m.take_effects();
        m.result(&host, pw, false);
        let (backoff, _) = timers(&m.take_effects())[0];
        m.timeout(&host, backoff);
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        let pw2 = host.begins()[0].1;
        host.take();
        m.event(&host, pw2, PW, &query(1, "Password:", true));
        assert!(host.take().is_empty(), "the held answer is never replayed");
        assert!(m.view().sensitive, "the new question takes fresh input");
        m.submit(&host, "fresh".into());
        assert_eq!(host.take(), vec![Call::Answer(1, "fresh".into())]);
    }

    #[test]
    fn hidden_input_never_reaches_a_visible_question() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, true);
        let pw = host.begins()[0].1;
        host.take();
        m.take_effects();
        m.submit(&host, "hidden-early".into());
        m.event(&host, pw, PW, &query(1, "Username:", false));
        assert!(host.take().is_empty(), "not sent as a visible answer");
        assert!(m.take_effects().contains(&Effect::ClearEntry));
        let v = m.view();
        assert_eq!(
            (v.secret, v.hint.as_str(), v.sensitive),
            (false, "Username", true)
        );
        m.submit(&host, "visible".into());
        assert_eq!(host.take(), vec![Call::Answer(1, "visible".into())]);
    }

    /// GDM 51 reports `PAM_MAXTRIES` as service-unavailable with the
    /// max-tries message (gdm-session.c `report_and_stop_conversation`);
    /// on the unlock screen authServices.js `_canRetry` always retries and
    /// authServicesLegacy.js `_handleOnConversationStopped` returns early
    /// for an unavailable service, so the prompt stays and fingerprint
    /// stays off until the next reset.
    #[test]
    fn fingerprint_max_tries_stops_fingerprint_and_keeps_the_prompt() {
        let max = "You reached the maximum fingerprint authentication attempts, please try another method";
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.text_changed(true);
        m.take_effects();
        m.event(&host, fp, FP, &problem(max));
        m.event(&host, fp, FP, &AuthEvent::Unavailable);
        m.result(&host, fp, false);
        let e = m.take_effects();
        assert!(e.contains(&Effect::WiggleMessage), "the message wiggles");
        assert!(e.contains(&Effect::Announce(max.into())));
        assert!(
            !e.iter()
                .any(|e| matches!(e, Effect::ClearEntry | Effect::WiggleEntry)),
            "the typed password stays: {e:?}"
        );
        assert_eq!(m.view().message, Some((max.into(), MessageKind::Error)));
        // Its read time passes; nothing cancels or begins again.
        let mut pending = timers(&e);
        while let Some((token, _)) = pending.pop() {
            m.timeout(&host, token);
            pending.extend(timers(&m.take_effects()));
        }
        assert_eq!(m.view().message, None);
        assert!(host.take().is_empty(), "no cancel, no restart");
        let v = m.view();
        assert_eq!(
            (v.secret, v.hint.as_str(), v.sensitive),
            (true, "Password", true)
        );
        assert_eq!(m.prompt_step(), 1);
        m.submit(&host, "secret".into());
        assert_eq!(host.take(), vec![Call::Answer(1, "secret".into())]);
        // A password failure's reset tries the reader again.
        m.event(&host, pw, PW, &problem("Sorry"));
        m.result(&host, pw, false);
        let wait = timers(&m.take_effects())
            .into_iter()
            .find(|(_, ms)| *ms == WAIT_PENDING_MESSAGES_MS)
            .unwrap()
            .0;
        host.take();
        m.timeout(&host, wait);
        let services: Vec<AuthService> = host.begins().iter().map(|(s, _)| *s).collect();
        assert_eq!(
            services,
            vec![AuthService::Password, AuthService::Fingerprint]
        );
    }

    #[test]
    fn fingerprint_max_tries_then_the_clock_offers_fingerprint_again() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, fp, FP, &problem("max"));
        m.event(&host, fp, FP, &AuthEvent::Unavailable);
        m.result(&host, fp, false);
        host.take();
        assert!(m.cancel(&host), "step 0: Escape returns to the clock");
        assert_eq!(host.take(), vec![Call::Cancel]);
        m.result(&host, pw, false);
        m.show_prompt(&host, false);
        let services: Vec<AuthService> = host.begins().iter().map(|(s, _)| *s).collect();
        assert_eq!(
            services,
            vec![AuthService::Password, AuthService::Fingerprint]
        );
    }

    /// authServicesLegacy.js `_handleOnConversationStarted` and
    /// `_setFingerprintReady`: the method shows once the reader has waited
    /// 500 ms, stays over a soft reset, and goes with the service or the
    /// prompt.
    #[test]
    fn background_fingerprint_shows_while_the_reader_is_ready() {
        let scan = AuthEvent::FingerprintScan { swipe: false };
        let ready_timer = |m: &mut AuthMachine| {
            timers(&m.take_effects())
                .into_iter()
                .find(|(_, ms)| *ms == FINGERPRINT_READY_TIMEOUT_MS)
                .map(|(token, _)| token)
        };
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        assert!(!m.view().background_fingerprint);
        assert_eq!(ready_timer(&mut m), None, "no reader is waiting yet");
        m.event(&host, fp, FP, &scan);
        assert!(!m.view().background_fingerprint, "not before 500 ms");
        let token = ready_timer(&mut m).unwrap();
        m.event(&host, fp, FP, &scan);
        assert_eq!(ready_timer(&mut m), None, "one timer at a time");
        m.timeout(&host, token);
        assert!(m.view().background_fingerprint);
        assert!(traces(&m.take_effects())
            .contains(&"lock auth method service=fingerprint ready=true".to_owned()));

        // A soft reset (Back, a wrong password) keeps the mechanism.
        m.restart(&host);
        assert!(m.view().background_fingerprint);
        m.result(&host, pw, false);
        m.result(&host, fp, false);
        let fp = host.begins().last().unwrap().1;
        host.take();

        // Max tries, or no enrolled prints: the service is unavailable.
        m.event(&host, fp, FP, &AuthEvent::Unavailable);
        assert!(!m.view().background_fingerprint);
        assert!(traces(&m.take_effects())
            .contains(&"lock auth method service=fingerprint ready=false".to_owned()));
        m.result(&host, fp, false);

        // The clock takes the prompt, its methods and a pending timer.
        for landed in [false, true] {
            let host = Fake::new();
            let mut m = AuthMachine::new(1.0);
            let (_, fp) = started(&mut m, &host);
            m.event(&host, fp, FP, &scan);
            let token = ready_timer(&mut m).unwrap();
            if landed {
                m.timeout(&host, token);
            }
            assert!(m.cancel(&host));
            m.timeout(&host, token);
            assert!(!m.view().background_fingerprint);
        }
    }

    #[test]
    fn a_fingerprint_that_ends_before_it_is_ready_never_shows() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (_, fp) = started(&mut m, &host);
        m.event(&host, fp, FP, &AuthEvent::FingerprintScan { swipe: false });
        let pending = timers(&m.take_effects());
        m.result(&host, fp, false);
        for (token, _) in pending {
            m.timeout(&host, token);
        }
        assert!(!m.view().background_fingerprint);
    }

    #[test]
    fn fingerprint_unavailable_drops_the_hint_without_restart() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, fp, FP, &AuthEvent::FingerprintScan { swipe: true });
        assert_eq!(
            m.view().message,
            Some(("(or swipe finger across reader)".into(), MessageKind::Hint))
        );
        m.event(&host, fp, FP, &info("Verification timed out"));
        assert_eq!(
            m.view().message.as_ref().unwrap().1,
            MessageKind::Hint,
            "info is only a cue"
        );
        m.event(&host, fp, FP, &AuthEvent::Unavailable);
        assert_eq!(m.view().message, None);
        m.result(&host, fp, false);
        assert!(host.take().is_empty(), "no fingerprint restart");
        // A later reset for another reason tries the reader again.
        m.event(&host, pw, PW, &problem("Sorry"));
        m.result(&host, pw, false);
        let wait = timers(&m.take_effects())
            .into_iter()
            .find(|(_, ms)| *ms == WAIT_PENDING_MESSAGES_MS)
            .unwrap()
            .0;
        host.take();
        m.timeout(&host, wait);
        let services: Vec<AuthService> = host.begins().iter().map(|(s, _)| *s).collect();
        assert_eq!(
            services,
            vec![PW, FP],
            "both retired already: begin at once"
        );
    }

    #[test]
    fn password_unavailable_falls_back_to_single_password_unlock() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, false);
        let (pw, fp) = (host.begins()[0].1, host.begins()[1].1);
        host.take();
        m.submit(&host, "early".into());
        m.event(&host, pw, PW, &AuthEvent::Unavailable);
        assert!(m.legacy());
        assert_eq!(host.take(), vec![Call::Unlock("early".into())]);
        let e = m.take_effects();
        assert!(traces(&e).contains(&"lock auth fallback legacy-unlock".to_owned()));
        let pending = m.legacy_pending().unwrap();
        assert!(m.result(&host, pw, false), "the unavailable begin's Denied");
        assert!(host.take().is_empty(), "never restarted");
        assert!(m.result(&host, pending, false));
        assert_eq!(
            m.view().message,
            Some((LEGACY_FAILED.into(), MessageKind::Error))
        );
        assert!(m.view().sensitive);
        assert_eq!(m.view().hint, "Password");
        let e = m.take_effects();
        assert!(e.contains(&Effect::ClearEntry));
        assert!(e.contains(&Effect::WiggleEntry));
        m.submit(&host, "again".into());
        assert_eq!(host.take(), vec![Call::Unlock("again".into())]);
        m.submit(&host, "while-pending".into());
        assert!(host.take().is_empty());
        // The fallback outlives a reset within this lock.
        let fp = Some(fp);
        assert!(m.cancel(&host));
        m.show_prompt(&host, false);
        if let Some(fp) = fp {
            m.result(&host, fp, false);
        }
        let services: Vec<AuthService> = host.begins().iter().map(|(s, _)| *s).collect();
        assert_eq!(services, vec![FP]);
    }

    #[test]
    fn stale_request_ids_are_ignored() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, fp) = started(&mut m, &host);
        m.event(&host, 7, PW, &query(1, "Password:", true));
        m.event(&host, fp, PW, &query(1, "Password:", true));
        m.event(&host, pw, FP, &problem("x"));
        assert_eq!(m.prompt_step(), 0);
        assert_eq!(m.view().message, None);
        assert!(!m.result(&host, 7, false));
        assert!(!m.result(&host, 7, true));
    }

    #[test]
    fn unsendable_begin_reports_and_resumes_with_the_connection() {
        let host = Fake::new();
        host.sendable.set(false);
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, false);
        assert_eq!(
            m.view().message,
            Some((INIT_ERROR.into(), MessageKind::Error))
        );
        assert!(m.view().sensitive);
        m.submit(&host, "held".into());
        host.sendable.set(true);
        m.resume(&host);
        let pw = host.begins()[0].1;
        host.take();
        m.event(&host, pw, PW, &query(1, "Password:", true));
        assert!(host.take().is_empty(), "the error message is read first");
        let error = timers(&m.take_effects())
            .into_iter()
            .find(|(_, ms)| *ms == 2000)
            .unwrap();
        m.timeout(&host, error.0);
        assert_eq!(host.take(), vec![Call::Answer(1, "held".into())]);
    }

    #[test]
    fn reconnect_drops_everything_without_sending() {
        let host = Fake::new();
        let mut m = AuthMachine::new(1.0);
        let (pw, _) = started(&mut m, &host);
        m.event(&host, pw, PW, &query(1, "Password:", true));
        m.submit(&host, "in-flight".into());
        m.event(&host, pw, PW, &query(2, "PIN:", true));
        host.take();
        m.reconnected(&host);
        assert!(host.take().is_empty(), "no cancel, no begin, no answer");
        assert_eq!(m.prompt_step(), 0);
        assert!(m.view().sensitive);
        assert_eq!(m.view().message.unwrap().0, LEGACY_FAILED);
        assert!(
            !m.result(&host, pw, false),
            "the old connection's ids are gone"
        );
        m.resume(&host);
        assert_eq!(host.begins().len(), 2);
        m.resume(&host);
        assert_eq!(host.begins().len(), 2, "resumes once");
    }
}

#[cfg(test)]
mod ask_tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct Host1 {
        answers: RefCell<Vec<(u32, String)>>,
        begins: Cell<u64>,
        cancels: Cell<u32>,
        step_back: Cell<bool>,
    }

    impl Host for Host1 {
        fn begin(&self, service: AuthService) -> Option<u64> {
            (service == AuthService::Password).then(|| {
                self.begins.set(self.begins.get() + 1);
                self.begins.get()
            })
        }
        fn answer(&self, _: AuthService, sequence: u32, answer: String) -> Option<u64> {
            self.answers.borrow_mut().push((sequence, answer));
            Some(self.begins.get())
        }
        fn cancel(&self) -> Option<u64> {
            self.cancels.set(self.cancels.get() + 1);
            Some(0)
        }
        fn unlock(&self, _: String) -> Option<u64> {
            None
        }
        fn fingerprint_enabled(&self) -> bool {
            false
        }
        fn wiggle_ms(&self) -> u64 {
            0
        }
        fn cancel_requested(&self) -> bool {
            self.step_back.get()
        }
    }

    fn list() -> Ask {
        Ask::Choices {
            prompt: "Select Identity".into(),
            choices: vec![
                Choice {
                    key: "a".into(),
                    title: "Ada".into(),
                    subtitle: None,
                },
                Choice {
                    key: "b".into(),
                    title: "Bob".into(),
                    subtitle: Some("work".into()),
                },
            ],
        }
    }

    fn started() -> (Host1, AuthMachine) {
        let host = Host1::default();
        let mut m = AuthMachine::new(1.0);
        m.show_prompt(&host, false);
        (host, m)
    }

    #[test]
    fn a_choice_answers_its_query_once_and_counts_a_step() {
        let (host, mut m) = started();
        m.ask(&host, 1, 7, list());
        let v = m.view();
        assert_eq!(v.ask, Some(list()));
        assert!(v.sensitive);
        assert_eq!(m.prompt_step(), 1);
        // The entry does not answer a list.
        m.submit(&host, "typed".into());
        assert!(host.answers.borrow().is_empty());
        m.choose(&host, "b".into());
        assert_eq!(*host.answers.borrow(), vec![(7, "b".to_owned())]);
        assert_eq!(m.view().ask, None, "the list goes once chosen");
        m.choose(&host, "a".into());
        assert_eq!(host.answers.borrow().len(), 1, "answered once");
        // The next question is the PIN: entry back, step 2, Back shows.
        m.event(
            &host,
            1,
            AuthService::Password,
            &AuthEvent::Query {
                sequence: 8,
                question: "PIN:".into(),
                secret: true,
            },
        );
        let v = m.view();
        assert_eq!((v.ask, v.hint.as_str(), v.back), (None, "PIN", true));
    }

    /// Only a list clears what was typed before the first step; the login
    /// screen's other steps clear from the second step on.
    #[test]
    fn a_first_button_or_web_login_keeps_the_entry_and_a_first_list_clears_it() {
        let button = || Ask::Button {
            label: "Log In".into(),
        };
        let web = Ask::WebLogin {
            message: "m".into(),
            url: "u".into(),
            code: None,
        };
        for (first, cleared) in [(button(), false), (web, false), (list(), true)] {
            let (host, mut m) = started();
            m.take_effects();
            m.ask(&host, 1, 1, first.clone());
            assert_eq!(
                m.take_effects().contains(&Effect::ClearEntry),
                cleared,
                "{first:?}"
            );
            m.ask(&host, 1, 2, button());
            assert!(m.take_effects().contains(&Effect::ClearEntry));
        }
    }

    #[test]
    fn web_login_done_waits_and_an_instruction_list_takes_no_answer() {
        let (host, mut m) = started();
        m.ask(
            &host,
            1,
            3,
            Ask::Choices {
                prompt: "Insert security key".into(),
                choices: Vec::new(),
            },
        );
        m.choose(&host, String::new());
        assert!(host.answers.borrow().is_empty());
        let web = Ask::WebLogin {
            message: "Log in online".into(),
            url: "https://idp.example/device".into(),
            code: Some("1234".into()),
        };
        m.ask(&host, 1, 4, web.clone());
        m.choose(&host, String::new());
        assert_eq!(*host.answers.borrow(), vec![(4, String::new())]);
        let v = m.view();
        assert_eq!((v.ask, v.loading), (Some(web), true));
        // A soft reset drops the dialog and begins again.
        m.restart(&host);
        let v = m.view();
        assert_eq!((v.ask, v.loading), (None, false));
        assert_eq!(host.cancels.get(), 1);
    }

    #[test]
    fn a_conversation_that_steps_back_itself_keeps_the_prompt() {
        let (host, mut m) = started();
        m.ask(
            &host,
            1,
            1,
            Ask::Button {
                label: "Log In".into(),
            },
        );
        m.choose(&host, String::new());
        m.ask(
            &host,
            1,
            2,
            Ask::WebLogin {
                message: "m".into(),
                url: "u".into(),
                code: None,
            },
        );
        assert_eq!(m.prompt_step(), 2);
        host.step_back.set(true);
        assert!(!m.cancel(&host), "the user list does not come back");
        assert_eq!(m.prompt_step(), 0);
        assert_eq!(host.cancels.get(), 0, "nothing cancelled at GDM");
        host.step_back.set(false);
        assert!(m.can_select());
        m.set_prompt_step(0);
        assert!(m.cancel(&host), "first step: back to the list");
    }
}
