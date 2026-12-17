//! Lock-screen authentication through PAM (#62, the 004 gate).
//!
//! The lock screen verifies the session's own user the way swaylock does:
//! a PAM transaction against the `tuna-lock` service (`/etc/pam.d/tuna-lock`,
//! shipped with the package, which includes `login`). Checking one's own
//! password needs no privilege: pam_unix hands it to its setuid helper.
//! Fingerprint unlock is its own transaction against `tuna-lock-fingerprint`
//! (`pam_fprintd` plus `login`'s account stack), as GDM runs
//! `gdm-fingerprint` (#1162 F5).
//!
//! libpam is loaded at run time, so builds need no PAM headers and a
//! system without libpam fails closed. [`PamClient`] answers the
//! [`UnlockClient`](crate::unlock::UnlockClient) seam, so the prompt flow
//! and its silent-failure rules stay in one place. The transaction runs
//! in a private helper owned by a stable creator thread. A deadline denies
//! without releasing a still-live or quarantined helper.

use std::ffi::{c_char, c_int, c_void, CString};
use std::time::Duration;

use crate::unlock::{AuthReply, Unreachable};

/// PAM service the lock screen authenticates against.
pub const DEFAULT_SERVICE: &str = "tuna-lock";
/// Environment override for the service name (tests, distributions).
pub const SERVICE_ENV: &str = "TUNA_PAM_SERVICE";
/// PAM service the lock screen's fingerprint conversation runs.
pub const DEFAULT_FINGERPRINT_SERVICE: &str = "tuna-lock-fingerprint";
/// Environment override for the fingerprint service name.
pub const FINGERPRINT_SERVICE_ENV: &str = "TUNA_PAM_FINGERPRINT_SERVICE";
/// PAM service the lock screen's smart-card conversation runs.
pub const DEFAULT_SMARTCARD_SERVICE: &str = "tuna-lock-smartcard";
/// Environment override for the smart-card service name.
pub const SMARTCARD_SERVICE_ENV: &str = "TUNA_PAM_SMARTCARD_SERVICE";
/// Longest the compositor waits for one PAM transaction.
pub const DEADLINE: Duration = Duration::from_secs(10);

const PAM_SUCCESS: c_int = 0;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;
const PAM_CONV_ERR: c_int = 19;
const PAM_SILENT: c_int = 0x8000;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

type ConvFn = unsafe extern "C" fn(
    c_int,
    *mut *const PamMessage,
    *mut *mut PamResponse,
    *mut c_void,
) -> c_int;

#[repr(C)]
struct PamConv {
    conv: ConvFn,
    appdata_ptr: *mut c_void,
}

type PamStart =
    unsafe extern "C" fn(*const c_char, *const c_char, *const PamConv, *mut *mut c_void) -> c_int;
type PamFlagsFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;

/// Credentials the conversation hands out, zeroed on drop.
struct Secrets {
    user: CString,
    password: CString,
}

impl Drop for Secrets {
    fn drop(&mut self) {
        let bytes = std::mem::take(&mut self.password).into_bytes_with_nul();
        let mut bytes = bytes;
        for b in bytes.iter_mut() {
            // Volatile so the wipe is not optimized away.
            unsafe { std::ptr::write_volatile(b, 0) };
        }
    }
}

/// True when `text` asks for a fingerprint rather than a typed secret
/// (#366): unlock must never answer it with the typed password.
///
/// Matches fprintd's `pam/fingerprint-strings.h` English source strings
/// ("Place your finger on the fingerprint reader", "Swipe your finger
/// across ...", "Swipe your finger again", "Swipe was too short, try
/// again", per-finger variants) plus the generic "fingerprint"/"fprint"
/// words. A bare "swipe" counts on its own: typed secrets are never
/// swiped. Localized strings do not match; that gap is recorded, not
/// guessed at.
pub fn is_fingerprint_prompt(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("fingerprint") || lower.contains("fprint") || lower.contains("swipe") {
        return true;
    }
    if !lower.contains("finger") {
        return false;
    }
    ["place", "scan", "reader", "touch", "sensor"]
        .iter()
        .any(|word| lower.contains(word))
}

/// True when a PAM message's text asks for a fingerprint rather than
/// a typed secret (#366). A null or undecodable message is not one:
/// the historical single-password behavior answers those unchanged.
unsafe fn message_asks_fingerprint(message: *const PamMessage) -> bool {
    let text = (*message).msg;
    if text.is_null() {
        return false;
    }
    let text = std::ffi::CStr::from_ptr(text).to_string_lossy();
    is_fingerprint_prompt(&text)
}

/// The PAM conversation: the password for hidden prompts, the user name
/// for visible ones, nothing for messages. Anything else fails it — as
/// does a hidden prompt that asks for a fingerprint (#366): distinct
/// credentials are never answered with the password, so a fprintd-backed
/// stack falls through to its own device flow instead of consuming the
/// password as a fingerprint answer.
unsafe extern "C" fn conversation(
    count: c_int,
    messages: *mut *const PamMessage,
    responses: *mut *mut PamResponse,
    appdata: *mut c_void,
) -> c_int {
    if count <= 0 || messages.is_null() || responses.is_null() || appdata.is_null() {
        return PAM_CONV_ERR;
    }
    let secrets = &*(appdata as *const Secrets);
    let count = count as usize;
    let out = libc::calloc(count, std::mem::size_of::<PamResponse>()) as *mut PamResponse;
    if out.is_null() {
        return PAM_CONV_ERR;
    }
    for i in 0..count {
        // Linux-PAM passes an array of pointers to messages.
        let message = *messages.add(i);
        if message.is_null() {
            free_responses(out, i);
            return PAM_CONV_ERR;
        }
        let reply = match (*message).msg_style {
            PAM_PROMPT_ECHO_OFF => {
                if message_asks_fingerprint(message) {
                    free_responses(out, i);
                    return PAM_CONV_ERR;
                }
                libc::strdup(secrets.password.as_ptr())
            }
            PAM_PROMPT_ECHO_ON => libc::strdup(secrets.user.as_ptr()),
            PAM_ERROR_MSG | PAM_TEXT_INFO => std::ptr::null_mut(),
            _ => {
                free_responses(out, i);
                return PAM_CONV_ERR;
            }
        };
        (*out.add(i)).resp = reply;
        (*out.add(i)).resp_retcode = 0;
    }
    *responses = out;
    PAM_SUCCESS
}

/// Free the first `filled` responses (wiping them) and the array.
unsafe fn free_responses(out: *mut PamResponse, filled: usize) {
    for i in 0..filled {
        let resp = (*out.add(i)).resp;
        if !resp.is_null() {
            let len = libc::strlen(resp);
            std::ptr::write_bytes(resp, 0, len);
            libc::free(resp as *mut c_void);
        }
    }
    libc::free(out as *mut c_void);
}

/// Authenticate `user` with `password` against `service`: auth, then
/// account checks (expired or locked accounts stay locked). Any failure,
/// including a missing libpam, is `false`.
pub fn authenticate(service: &str, user: &str, password: &str) -> bool {
    let (Ok(service), Ok(user_c), Ok(password)) = (
        CString::new(service),
        CString::new(user),
        CString::new(password),
    ) else {
        return false;
    };
    let secrets = Box::new(Secrets {
        user: user_c.clone(),
        password,
    });
    unsafe {
        // Load libpam into the global scope and resolve symbols there,
        // as a program linked against it would: preloaded wrappers
        // (pam_wrapper in tests) interpose exactly as they do for it.
        use libloading::os::unix::{Library, RTLD_GLOBAL, RTLD_NOW};
        let Ok(_libpam) = Library::open(Some("libpam.so.0"), RTLD_NOW | RTLD_GLOBAL) else {
            return false;
        };
        let lib = Library::this();
        let (Ok(start), Ok(auth), Ok(acct), Ok(end)) = (
            lib.get::<PamStart>(b"pam_start\0"),
            lib.get::<PamFlagsFn>(b"pam_authenticate\0"),
            lib.get::<PamFlagsFn>(b"pam_acct_mgmt\0"),
            lib.get::<PamFlagsFn>(b"pam_end\0"),
        ) else {
            return false;
        };
        let conv = PamConv {
            conv: conversation,
            appdata_ptr: &*secrets as *const Secrets as *mut c_void,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        if start(service.as_ptr(), user_c.as_ptr(), &conv, &mut handle) != PAM_SUCCESS
            || handle.is_null()
        {
            return false;
        }
        let mut status = auth(handle, PAM_SILENT);
        if status == PAM_SUCCESS {
            status = acct(handle, PAM_SILENT);
        }
        end(handle, status);
        status == PAM_SUCCESS
    }
}

/// A bounded facade over the stable private-helper owner. A denial or caller
/// return never frees its backend admission while the helper remains unretired.
pub fn authenticate_with_deadline(service: &str, user: &str, password: &str) -> bool {
    let Some(backend) = crate::pam_backend::Backend::live() else {
        return false;
    };
    let Ok(mut ticket) = backend.begin(
        service.to_owned(),
        user.to_owned(),
        tuna_shell_control::Secret(password.to_owned()),
        crate::pam_cancel::Cancellation::default(),
    ) else {
        return false;
    };
    matches!(ticket.initial(), crate::pam_backend::Initial::Finished(result) if result.authenticated())
}

/// The service to use: [`SERVICE_ENV`] when set, else [`DEFAULT_SERVICE`].
pub fn service() -> String {
    service_from(SERVICE_ENV, DEFAULT_SERVICE)
}

/// The fingerprint service: [`FINGERPRINT_SERVICE_ENV`] when set, else
/// [`DEFAULT_FINGERPRINT_SERVICE`].
pub fn fingerprint_service() -> String {
    service_from(FINGERPRINT_SERVICE_ENV, DEFAULT_FINGERPRINT_SERVICE)
}

/// The smart-card service: [`SMARTCARD_SERVICE_ENV`] when set, else
/// [`DEFAULT_SMARTCARD_SERVICE`].
pub fn smartcard_service() -> String {
    service_from(SMARTCARD_SERVICE_ENV, DEFAULT_SMARTCARD_SERVICE)
}

fn service_from(variable: &str, default: &str) -> String {
    std::env::var(variable)
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_owned())
}

/// [`UnlockClient`](crate::unlock::UnlockClient) over PAM: one hidden
/// prompt, then acceptance or a generic refusal.
pub struct PamClient {
    service: String,
    user: Option<String>,
    backend: Option<crate::pam_backend::Backend>,
}

impl PamClient {
    /// Trusted Rust fixture seam; production always uses the held self image.
    #[doc(hidden)]
    pub fn with_backend(service: impl Into<String>, backend: crate::pam_backend::Backend) -> Self {
        Self {
            service: service.into(),
            user: None,
            backend: Some(backend),
        }
    }
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            user: None,
            backend: crate::pam_backend::Backend::live(),
        }
    }
}

impl crate::unlock::UnlockClient for PamClient {
    fn begin(&mut self, user: &str) -> Result<AuthReply, Unreachable> {
        self.user = Some(user.to_owned());
        Ok(AuthReply::Prompt {
            text: "Password:".to_owned(),
            secret: true,
        })
    }

    fn answer(&mut self, text: Option<String>) -> Result<AuthReply, Unreachable> {
        let password = text.map(crate::pam_backend::Credential::from_string);
        let (Some(user), Some(password)) = (self.user.as_deref(), password) else {
            return Ok(AuthReply::Refused);
        };
        let accepted = self.backend.as_ref().and_then(|backend| {
            backend.begin_credential(self.service.clone(), user.to_owned(), password,
                crate::pam_cancel::Cancellation::default()).ok()
        }).is_some_and(|mut ticket| {
            matches!(ticket.initial(), crate::pam_backend::Initial::Finished(result) if result.authenticated())
        });
        Ok(if accepted {
            AuthReply::Accepted
        } else {
            AuthReply::Refused
        })
    }

    fn cancel(&mut self) {
        self.user = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    /// Drive [`conversation`] with `messages`, returning the status and
    /// (on success) each reply text. Frees the C responses.
    fn run_all(messages: &[(c_int, Option<&str>)]) -> (c_int, Vec<Option<String>>) {
        let user = CString::new("ada").unwrap();
        let password = CString::new("s3cret").unwrap();
        let secrets = Box::new(Secrets { user, password });
        let prompts: Vec<Option<CString>> = messages
            .iter()
            .map(|(_, text)| text.map(|t| CString::new(t).unwrap()))
            .collect();
        let pam_messages: Vec<PamMessage> = prompts
            .iter()
            .zip(messages.iter())
            .map(|(prompt, (style, _))| PamMessage {
                msg_style: *style,
                msg: prompt.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            })
            .collect();
        let mut ptrs: Vec<*const PamMessage> = pam_messages
            .iter()
            .map(|m| m as *const PamMessage)
            .collect();
        let mut out: *mut PamResponse = std::ptr::null_mut();
        let rc = unsafe {
            conversation(
                ptrs.len() as c_int,
                ptrs.as_mut_ptr(),
                &mut out,
                &*secrets as *const Secrets as *mut c_void,
            )
        };
        let replies = if rc == PAM_SUCCESS && !out.is_null() {
            let mut replies = Vec::with_capacity(ptrs.len());
            for i in 0..ptrs.len() {
                let resp = unsafe { (*out.add(i)).resp };
                replies.push(if resp.is_null() {
                    None
                } else {
                    Some(
                        unsafe { std::ffi::CStr::from_ptr(resp) }
                            .to_string_lossy()
                            .into_owned(),
                    )
                });
            }
            unsafe { free_responses(out, ptrs.len()) };
            replies
        } else {
            Vec::new()
        };
        (rc, replies)
    }

    /// Drive [`conversation`] with one message, returning the status and
    /// (on success) the first reply text. Frees the C responses.
    fn run_once(style: c_int, text: Option<&str>) -> (c_int, Option<String>) {
        let (rc, mut replies) = run_all(&[(style, text)]);
        let reply = replies.pop().unwrap_or(None);
        (rc, reply)
    }

    #[test]
    fn password_prompt_still_gets_the_password() {
        let (rc, reply) = run_once(PAM_PROMPT_ECHO_OFF, Some("Password:"));
        assert_eq!(rc, PAM_SUCCESS);
        assert_eq!(reply.as_deref(), Some("s3cret"));
    }

    #[test]
    fn username_prompt_still_gets_the_user() {
        let (rc, reply) = run_once(PAM_PROMPT_ECHO_ON, Some("Login:"));
        assert_eq!(rc, PAM_SUCCESS);
        assert_eq!(reply.as_deref(), Some("ada"));
    }

    #[test]
    fn fingerprint_prompt_fails_instead_of_consuming_the_password() {
        for text in [
            "Place your finger on the fingerprint reader",
            "Swipe your finger across the fingerprint reader",
            "Swipe your finger again",
        ] {
            let (rc, reply) = run_once(PAM_PROMPT_ECHO_OFF, Some(text));
            assert_eq!(rc, PAM_CONV_ERR, "answered a fingerprint prompt: {text}");
            assert_eq!(reply, None);
        }
    }

    #[test]
    fn mixed_password_and_fingerprint_conversation_fails_closed() {
        // A stack that asks for a password and then a fingerprint: the
        // whole conversation fails rather than answering the password
        // prompt and handing the secret to the fingerprint one.
        let (rc, replies) = run_all(&[
            (PAM_PROMPT_ECHO_OFF, Some("Password:")),
            (
                PAM_PROMPT_ECHO_OFF,
                Some("Place your finger on the fingerprint reader"),
            ),
        ]);
        assert_eq!(rc, PAM_CONV_ERR);
        assert!(replies.is_empty());
    }

    #[test]
    fn null_message_text_keeps_historical_behavior() {
        let (rc, reply) = run_once(PAM_PROMPT_ECHO_OFF, None);
        assert_eq!(rc, PAM_SUCCESS);
        assert_eq!(reply.as_deref(), Some("s3cret"));
    }

    #[test]
    fn info_and_error_messages_stay_unanswered() {
        for style in [PAM_TEXT_INFO, PAM_ERROR_MSG] {
            let (rc, reply) = run_once(style, Some("Place your finger on the fingerprint reader"));
            assert_eq!(rc, PAM_SUCCESS);
            assert_eq!(reply, None);
        }
    }

    #[test]
    fn fingerprint_prompts_are_flagged() {
        for text in [
            "Place your finger on the fingerprint reader",
            "Swipe your finger across the fingerprint reader",
            "Swipe your right index finger across the fingerprint reader",
            "Place your left thumb on the fingerprint reader",
            "Swipe your finger again",
            "Place your finger on the reader again",
            "Swipe was too short, try again",
            "Verify fingerprint:",
        ] {
            assert!(is_fingerprint_prompt(text), "missed: {text}");
        }
    }

    #[test]
    fn password_and_pin_prompts_are_not_fingerprints() {
        for text in [
            "Password:",
            "PIN:",
            "Token:",
            "Username:",
            "Verification code:",
        ] {
            assert!(!is_fingerprint_prompt(text), "false hit: {text}");
        }
    }
}
