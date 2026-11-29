//! Lock-screen unlock path (session-lock, unlock task).
//!
//! Credential entry on the lock surface is verified by PAM's `tuna-lock`
//! service (see [`crate::pam`]), never by a parallel password check.
//! [`UnlockClient`] is the conversation seam: [`crate::pam::PamClient`]
//! is the PAM implementation and tests stub here. When the authenticator
//! is unreachable the attempt fails closed: the session stays locked and
//! silent.
//!
//! Unlock authenticates only: on success the pending conversation is
//! cancelled (nothing starts — this session is already running). Nothing
//! here touches lock state: the runtime alone clears the lock, through
//! `Runtime::apply_verified_unlock` and its epoch-checked grant. Failures
//! — bad credentials, authenticator errors, transport drops, endless
//! prompts — all collapse to [`UnlockOutcome::Denied`], which carries no
//! detail by construction. Secrets are never logged and authenticator
//! text never surfaces.

/// Upper bound on authenticator prompt rounds per unlock attempt. An
/// authenticator that keeps prompting (misconfiguration or abuse) denies
/// instead of looping forever.
pub const MAX_AUTH_ROUNDS: usize = 8;

/// Outcome of one unlock attempt. `Denied` covers every failure mode
/// — wrong credentials, authenticator errors, transport drops — and
/// carries no detail, so failures stay silent and leak nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnlockOutcome {
    /// The authenticator accepted the credentials.
    Unlocked,
    /// Anything else: stay locked, say nothing.
    Denied,
}

/// One authenticator reply in an unlock conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthReply {
    /// A question; `secret` masks the answer (PAM's echo-off prompt).
    Prompt { text: String, secret: bool },
    /// An informational or error notice that asks nothing: acknowledged
    /// with an empty answer.
    Notice,
    /// The credentials were accepted.
    Accepted,
    /// The credentials were refused. Never carries the authenticator's
    /// detail, which could distinguish bad user from bad secret.
    Refused,
}

/// The authenticator could not be reached or the conversation broke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreachable;

/// The conversation seam [`attempt_unlock`] drives.
/// [`crate::pam::PamClient`] is the production implementation; tests
/// stub here.
pub trait UnlockClient {
    /// Open an authentication attempt for `user`; the first reply.
    fn begin(&mut self, user: &str) -> Result<AuthReply, Unreachable>;
    /// Answer the last reply (`None` acknowledges a notice that carries
    /// no question).
    fn answer(&mut self, text: Option<String>) -> Result<AuthReply, Unreachable>;
    /// Release the attempt without starting anything.
    fn cancel(&mut self);
}

/// Username to authenticate as when unlocking: the session owner's
/// login name from the environment.
pub fn unlock_user() -> Option<String> {
    std::env::var("LOGNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .filter(|user| !user.is_empty())
}

/// Verify one entered password: open an attempt for `user`, answer at
/// most one ordinary secret prompt with the password (notices
/// auto-acknowledge), and report the outcome. Success cancels the
/// pending conversation — this session is already running, so nothing
/// starts.
///
/// Every failure collapses to [`UnlockOutcome::Denied`] with no
/// detail: wrong credentials, authenticator errors, transport failures,
/// and prompt loops beyond [`MAX_AUTH_ROUNDS`]. A visible prompt, a
/// fingerprint prompt, or a second secret prompt cancels the attempt:
/// the password is never replayed into a distinct challenge.
pub fn attempt_unlock(client: &mut impl UnlockClient, user: &str, password: &str) -> UnlockOutcome {
    let Ok(mut reply) = client.begin(user) else {
        return UnlockOutcome::Denied;
    };
    let mut password_used = false;
    for _ in 0..MAX_AUTH_ROUNDS {
        let answer = match reply {
            AuthReply::Prompt { text, secret } => {
                if !secret || password_used || crate::pam::is_fingerprint_prompt(&text) {
                    // No typed answer exists for a device or distinct
                    // challenge. Never replay the password into it.
                    client.cancel();
                    return UnlockOutcome::Denied;
                }
                password_used = true;
                Some(password.to_string())
            }
            AuthReply::Notice => None,
            AuthReply::Accepted => {
                // Authenticated only: release the pending attempt
                // without starting anything.
                client.cancel();
                return UnlockOutcome::Unlocked;
            }
            AuthReply::Refused => return UnlockOutcome::Denied,
        };
        reply = match client.answer(answer) {
            Ok(reply) => reply,
            Err(Unreachable) => return UnlockOutcome::Denied,
        };
    }
    UnlockOutcome::Denied
}

/// Verify `password` for `user` against PAM's `tuna-lock` service without
/// touching any lock state. Blocking (PAM may delay a failure for
/// seconds), so the runtime calls it on a worker thread.
pub fn verify(user: &str, password: &str) -> bool {
    crate::pam::authenticate_with_deadline(&crate::pam::service(), user, password)
}

/// Off-loop ownership path. PAM timeout emits denial while the SAME outer
/// wrapper waits for actual helper retirement; poison is never a retirement.
pub fn verify_owned(
    user: &str,
    password: tuna_shell_control::Secret,
    cancel: crate::pam_cancel::Cancellation,
    pending: impl FnMut(),
) -> crate::pam_backend::Verification {
    verify_owned_credential(
        user,
        crate::pam_backend::Credential::from_schema(password),
        cancel,
        pending,
    )
}

pub(crate) fn verify_owned_credential(
    user: &str,
    password: crate::pam_backend::Credential,
    cancel: crate::pam_cancel::Cancellation,
    pending: impl FnMut(),
) -> crate::pam_backend::Verification {
    let Some(backend) = crate::pam_backend::Backend::live() else {
        return crate::pam_backend::Verification::RejectedBeforeSpawn;
    };
    match backend.begin_credential(crate::pam::service(), user.to_owned(), password, cancel) {
        Ok(ticket) => ticket.wait_retired(pending),
        Err(result) => result,
    }
}

/// The session's user name, for unlocking: the login name of the process's
/// real uid, read with the reentrant `getpwuid_r`. `getpwuid` hands every
/// caller one static record, which another thread's lookup rewrites while
/// it is read; the lock's password and fingerprint owner threads and the
/// runtime look the name up concurrently (run 46218930536: an owner thread
/// read a name other than the attempt's and left GDM for the private
/// helper).
pub fn session_user() -> Option<String> {
    let mut stack = [0u8; 4096];
    match account_name(&mut stack) {
        Err(libc::ERANGE) => {
            let mut heap = vec![0u8; 1 << 16];
            account_name(&mut heap).ok().flatten()
        }
        result => result.ok().flatten(),
    }
}

/// `getpwuid_r` for the real uid into `buffer`: the name, `None` without
/// a record, or the error (`ERANGE` when `buffer` is too small).
fn account_name(buffer: &mut [u8]) -> Result<Option<String>, libc::c_int> {
    // SAFETY: getpwuid_r writes only `record`, `buffer` (its length passed)
    // and `found`; `pw_name` points into `buffer`, read before it is reused.
    unsafe {
        let mut record: libc::passwd = std::mem::zeroed();
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let code = libc::getpwuid_r(
            libc::getuid(),
            &mut record,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut found,
        );
        if code != 0 {
            return Err(code);
        }
        if found.is_null() {
            return Ok(None);
        }
        Ok(std::ffi::CStr::from_ptr(record.pw_name)
            .to_str()
            .ok()
            .map(str::to_owned))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Run 46218930536: the lock's owner thread read another thread's
    /// `getpwuid` record as the session user. Read reentrantly, the session
    /// user stays its own while another thread looks up another account
    /// (`getpwuid` itself returned the other name up to 12 times in 20 000
    /// reads here).
    #[test]
    fn the_session_user_survives_concurrent_passwd_lookups() {
        let own = session_user().expect("kernel session account");
        // SAFETY: getuid has no preconditions.
        let other = if unsafe { libc::getuid() } == 0 {
            65534
        } else {
            0
        };
        let stop = AtomicBool::new(false);
        let wrong: usize = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    // SAFETY: the returned record is never read.
                    unsafe { libc::getpwuid(other) };
                }
            });
            let readers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        (0..25_000)
                            .filter(|_| session_user().as_deref() != Some(own.as_str()))
                            .count()
                    })
                })
                .collect();
            let wrong = readers.into_iter().map(|r| r.join().unwrap()).sum();
            stop.store(true, Ordering::Relaxed);
            wrong
        });
        assert_eq!(wrong, 0);
    }

    fn secret_prompt(text: &str) -> AuthReply {
        AuthReply::Prompt {
            text: text.to_string(),
            secret: true,
        }
    }

    fn visible_prompt(text: &str) -> AuthReply {
        AuthReply::Prompt {
            text: text.to_string(),
            secret: false,
        }
    }

    /// Scripted seam stub: canned replies for `begin` then each
    /// `answer`, recording every answer verbatim.
    struct ScriptStub {
        replies: VecDeque<Result<AuthReply, Unreachable>>,
        answers: Vec<Option<String>>,
        cancelled: bool,
    }

    impl ScriptStub {
        fn new(replies: Vec<Result<AuthReply, Unreachable>>) -> Self {
            Self {
                replies: replies.into(),
                answers: Vec::new(),
                cancelled: false,
            }
        }

        fn next_reply(&mut self) -> Result<AuthReply, Unreachable> {
            self.replies.pop_front().unwrap_or(Err(Unreachable))
        }
    }

    impl UnlockClient for ScriptStub {
        fn begin(&mut self, _user: &str) -> Result<AuthReply, Unreachable> {
            self.next_reply()
        }

        fn answer(&mut self, text: Option<String>) -> Result<AuthReply, Unreachable> {
            self.answers.push(text);
            self.next_reply()
        }

        fn cancel(&mut self) {
            self.cancelled = true;
        }
    }

    #[test]
    fn fingerprint_questions_never_receive_password_and_cancel_the_attempt() {
        let text = "Place your finger on the fingerprint reader";
        for prompt in [secret_prompt(text), visible_prompt(text)] {
            let mut stub = ScriptStub::new(vec![Ok(prompt), Ok(AuthReply::Accepted)]);
            assert_eq!(
                attempt_unlock(&mut stub, "ada", "owned-fixture-secret"),
                UnlockOutcome::Denied
            );
            assert!(stub.answers.is_empty());
            assert!(stub.cancelled);
        }
    }
    #[test]
    fn password_then_fingerprint_does_not_replay_password_into_second_question() {
        let mut stub = ScriptStub::new(vec![
            Ok(secret_prompt("Password:")),
            Ok(secret_prompt("Swipe your finger again")),
            Ok(AuthReply::Accepted),
        ]);
        assert_eq!(
            attempt_unlock(&mut stub, "ada", "owned-fixture-secret"),
            UnlockOutcome::Denied
        );
        assert_eq!(stub.answers, [Some("owned-fixture-secret".into())]);
        assert!(stub.cancelled);
    }
    #[test]
    fn fingerprint_notice_remains_empty_ack_then_normal_password_succeeds() {
        let mut stub = ScriptStub::new(vec![
            Ok(AuthReply::Notice),
            Ok(secret_prompt("Password:")),
            Ok(AuthReply::Accepted),
        ]);
        assert_eq!(
            attempt_unlock(&mut stub, "ada", "owned-fixture-secret"),
            UnlockOutcome::Unlocked
        );
        assert_eq!(stub.answers, [None, Some("owned-fixture-secret".into())]);
        assert!(stub.cancelled);
    }

    #[test]
    fn correct_password_unlocks_and_releases_the_attempt() {
        let mut stub = ScriptStub::new(vec![
            Ok(secret_prompt("Password:")),
            Ok(AuthReply::Accepted),
        ]);
        assert_eq!(
            attempt_unlock(&mut stub, "ada", "s3cret"),
            UnlockOutcome::Unlocked
        );
        // The entered credential is what the conversation carried.
        assert_eq!(stub.answers, vec![Some("s3cret".to_string())]);
        // Success never starts a session: the pending attempt is out.
        assert!(stub.cancelled);
    }

    #[test]
    fn wrong_password_denies_without_release() {
        let mut stub =
            ScriptStub::new(vec![Ok(secret_prompt("Password:")), Ok(AuthReply::Refused)]);
        assert_eq!(
            attempt_unlock(&mut stub, "mallory", "wrong"),
            UnlockOutcome::Denied
        );
        assert!(!stub.cancelled);
    }

    #[test]
    fn authenticator_unreachable_denies_silently() {
        let mut stub = ScriptStub::new(vec![Err(Unreachable)]);
        assert_eq!(
            attempt_unlock(&mut stub, "ada", "s3cret"),
            UnlockOutcome::Denied
        );
        assert!(stub.answers.is_empty());
    }

    #[test]
    fn mid_conversation_drop_denies() {
        let mut stub = ScriptStub::new(vec![Ok(secret_prompt("Password:")), Err(Unreachable)]);
        assert_eq!(
            attempt_unlock(&mut stub, "ada", "s3cret"),
            UnlockOutcome::Denied
        );
    }

    #[test]
    fn distinct_pin_or_visible_prompt_never_receives_reused_password() {
        for second in [
            secret_prompt("Separate PIN:"),
            visible_prompt("Visible second challenge"),
        ] {
            let mut stub = ScriptStub::new(vec![
                Ok(secret_prompt("Password:")),
                Ok(second),
                Ok(AuthReply::Accepted),
            ]);
            assert_eq!(
                attempt_unlock(&mut stub, "ada", "owned-first-answer"),
                UnlockOutcome::Denied
            );
            assert_eq!(stub.answers, [Some("owned-first-answer".into())]);
            assert!(stub.cancelled);
        }
        let mut stub = ScriptStub::new(vec![Ok(visible_prompt("PIN:"))]);
        assert_eq!(
            attempt_unlock(&mut stub, "ada", "owned-first-answer"),
            UnlockOutcome::Denied
        );
        assert!(stub.answers.is_empty());
        assert!(stub.cancelled);
    }

    #[test]
    fn endless_prompts_deny_bounded() {
        let mut stub = ScriptStub::new(
            (0..MAX_AUTH_ROUNDS + 4)
                .map(|_| Ok(secret_prompt("Password:")))
                .collect(),
        );
        assert_eq!(
            attempt_unlock(&mut stub, "ada", "s3cret"),
            UnlockOutcome::Denied
        );
        assert_eq!(stub.answers.len(), 1);
    }

    #[test]
    fn endless_notices_deny_bounded() {
        let mut stub = ScriptStub::new(
            (0..MAX_AUTH_ROUNDS + 4)
                .map(|_| Ok(AuthReply::Notice))
                .collect(),
        );
        assert_eq!(
            attempt_unlock(&mut stub, "ada", "s3cret"),
            UnlockOutcome::Denied
        );
        assert_eq!(stub.answers.len(), MAX_AUTH_ROUNDS);
        assert!(stub.answers.iter().all(Option::is_none));
    }

    #[test]
    fn notice_auto_acknowledges_empty() {
        let mut stub = ScriptStub::new(vec![Ok(AuthReply::Notice), Ok(AuthReply::Accepted)]);
        assert_eq!(
            attempt_unlock(&mut stub, "ada", "s3cret"),
            UnlockOutcome::Unlocked
        );
        // A notice carries no question: acknowledged empty, unprompted.
        assert_eq!(stub.answers, vec![None]);
    }

    #[test]
    fn unlock_user_reads_session_owner() {
        let outer_logname = std::env::var_os("LOGNAME");
        let outer_user = std::env::var_os("USER");
        unsafe {
            std::env::set_var("LOGNAME", "ada");
            std::env::remove_var("USER");
        }
        assert_eq!(unlock_user().as_deref(), Some("ada"));
        unsafe {
            std::env::remove_var("LOGNAME");
            std::env::set_var("USER", "grace");
        }
        assert_eq!(unlock_user().as_deref(), Some("grace"));
        unsafe {
            std::env::remove_var("LOGNAME");
            std::env::remove_var("USER");
        }
        assert_eq!(unlock_user(), None);
        unsafe {
            match outer_logname {
                Some(value) => std::env::set_var("LOGNAME", value),
                None => std::env::remove_var("LOGNAME"),
            }
            match outer_user {
                Some(value) => std::env::set_var("USER", value),
                None => std::env::remove_var("USER"),
            }
        }
    }
}
