use std::fmt;
use std::time::{Duration, Instant};

use p2panda_core::VerifyingKey;

use crate::code::{InvitationCode, RandomSourceError};

/// How long a new invitation can be claimed.
pub const LIFETIME: Duration = Duration::from_secs(10 * 60);
/// The wrong code that ends an invitation.
pub const MAX_WRONG_CODES: u8 = 5;

/// One invitation, kept by the host.
///
/// Each method that depends on time takes `now` from the caller's monotonic
/// clock. Expiry is noticed on such a call, and is then final.
#[derive(Debug)]
pub struct Invitation {
    host: VerifyingKey,
    expires_at: Instant,
    inner: Inner,
}

/// The code exists only while the invitation is waiting.
#[derive(Debug)]
enum Inner {
    Waiting {
        code: InvitationCode,
        wrong_codes: u8,
    },
    Claimed(VerifyingKey),
    Ended(EndReason),
}

/// Where an invitation is in its life. None of these is consent: see the
/// crate documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nobody has claimed it yet.
    Waiting,
    /// Bound to this helper key, and to no other.
    Claimed(VerifyingKey),
    /// Over, for good.
    Ended(EndReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Cancelled,
    Expired,
    TooManyWrongCodes,
}

/// Why a claim was refused. It never contains a code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimError {
    WrongCode,
    /// The helper key is the host's own.
    HostKey,
    /// The code was already used, by this key or another.
    AlreadyClaimed,
    Ended(EndReason),
}

impl fmt::Display for ClaimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::WrongCode => "wrong invitation code",
            Self::HostKey => "the host cannot claim its own invitation",
            Self::AlreadyClaimed => "the invitation was already claimed",
            Self::Ended(EndReason::Cancelled) => "the invitation was cancelled",
            Self::Ended(EndReason::Expired) => "the invitation has expired",
            Self::Ended(EndReason::TooManyWrongCodes) => {
                "the invitation ended after too many wrong codes"
            }
        })
    }
}

impl std::error::Error for ClaimError {}

impl Invitation {
    /// Creates an invitation for `host` that can be claimed for [`LIFETIME`].
    pub fn new(host: VerifyingKey, now: Instant) -> Result<Self, RandomSourceError> {
        Ok(Self {
            host,
            expires_at: now + LIFETIME,
            inner: Inner::Waiting {
                code: InvitationCode::generate()?,
                wrong_codes: 0,
            },
        })
    }

    /// The key of the person who asked for help.
    pub fn host(&self) -> VerifyingKey {
        self.host
    }

    /// The code to show to the host, while the invitation is waiting.
    pub fn code(&mut self, now: Instant) -> Option<&InvitationCode> {
        self.expire(now);
        match &self.inner {
            Inner::Waiting { code, .. } => Some(code),
            Inner::Claimed(_) | Inner::Ended(_) => None,
        }
    }

    pub fn state(&mut self, now: Instant) -> State {
        self.expire(now);
        match self.inner {
            Inner::Waiting { .. } => State::Waiting,
            Inner::Claimed(helper) => State::Claimed(helper),
            Inner::Ended(reason) => State::Ended(reason),
        }
    }

    /// Binds the invitation to `helper` if `code` is right, and consumes the
    /// code.
    ///
    /// The caller must already have authenticated `helper`; this method cannot
    /// check it. Success is not consent to share anything.
    pub fn claim(
        &mut self,
        code: &InvitationCode,
        helper: VerifyingKey,
        now: Instant,
    ) -> Result<(), ClaimError> {
        self.expire(now);
        let (expected, wrong_codes) = match &mut self.inner {
            Inner::Waiting { code, wrong_codes } => (code, wrong_codes),
            Inner::Claimed(_) => return Err(ClaimError::AlreadyClaimed),
            Inner::Ended(reason) => return Err(ClaimError::Ended(*reason)),
        };
        // Before the code, so that it says nothing about the code.
        if helper == self.host {
            return Err(ClaimError::HostKey);
        }
        if expected.matches(code) {
            self.inner = Inner::Claimed(helper);
            return Ok(());
        }
        *wrong_codes += 1;
        if *wrong_codes < MAX_WRONG_CODES {
            return Err(ClaimError::WrongCode);
        }
        self.inner = Inner::Ended(EndReason::TooManyWrongCodes);
        Err(ClaimError::Ended(EndReason::TooManyWrongCodes))
    }

    /// Ends the invitation, claimed or not. One that has already ended keeps
    /// its reason.
    pub fn cancel(&mut self, now: Instant) {
        self.expire(now);
        if !matches!(self.inner, Inner::Ended(_)) {
            self.inner = Inner::Ended(EndReason::Cancelled);
        }
    }

    /// Only the wait for a helper expires: a claim made in time stays bound
    /// until it is cancelled.
    fn expire(&mut self, now: Instant) {
        if matches!(self.inner, Inner::Waiting { .. }) && now >= self.expires_at {
            self.inner = Inner::Ended(EndReason::Expired);
        }
    }
}

#[cfg(test)]
mod tests {
    use p2panda_core::SigningKey;

    use super::*;

    fn key(seed: u8) -> VerifyingKey {
        SigningKey::from_bytes(&[seed; 32]).verifying_key()
    }

    /// An invitation of `key(1)`, and its code as the helper would type it.
    fn invitation(now: Instant) -> (Invitation, InvitationCode) {
        let mut invitation = Invitation::new(key(1), now).unwrap();
        let code = invitation.code(now).unwrap().reveal().parse().unwrap();
        (invitation, code)
    }

    fn wrong(code: &InvitationCode) -> InvitationCode {
        let mut text = code.reveal();
        let last = if text.ends_with('0') { "1" } else { "0" };
        text.replace_range(10.., last);
        text.parse().unwrap()
    }

    #[test]
    fn an_invitation_code_works_once_even_for_the_same_helper() {
        let now = Instant::now();
        let (mut invitation, code) = invitation(now);
        assert_eq!(invitation.state(now), State::Waiting);
        assert_eq!(invitation.claim(&code, key(2), now), Ok(()));
        assert_eq!(
            invitation.claim(&code, key(2), now),
            Err(ClaimError::AlreadyClaimed)
        );
        assert!(invitation.code(now).is_none());
    }

    #[test]
    fn a_second_helper_key_cannot_take_over_an_invitation() {
        let now = Instant::now();
        let (mut invitation, code) = invitation(now);
        invitation.claim(&code, key(2), now).unwrap();
        for _ in 0..=MAX_WRONG_CODES {
            for code in [&code, &wrong(&code)] {
                assert_eq!(
                    invitation.claim(code, key(3), now),
                    Err(ClaimError::AlreadyClaimed)
                );
            }
        }
        assert_eq!(invitation.state(now), State::Claimed(key(2)));
    }

    #[test]
    fn an_invitation_expires_exactly_at_its_lifetime() {
        let start = Instant::now();
        let end = start + Duration::from_secs(600);
        let (mut early, code) = invitation(start);
        assert_eq!(
            early.claim(&code, key(2), end - Duration::from_nanos(1)),
            Ok(())
        );

        let (mut late, code) = invitation(start);
        assert_eq!(
            late.claim(&code, key(2), end),
            Err(ClaimError::Ended(EndReason::Expired))
        );
        // Final, even if a caller passes an older time afterwards.
        assert_eq!(late.state(start), State::Ended(EndReason::Expired));
        assert!(late.code(start).is_none());
    }

    #[test]
    fn a_claimed_invitation_outlives_the_wait_for_a_helper() {
        let start = Instant::now();
        let (mut invitation, code) = invitation(start);
        invitation.claim(&code, key(2), start).unwrap();
        assert_eq!(
            invitation.state(start + 2 * LIFETIME),
            State::Claimed(key(2))
        );
    }

    #[test]
    fn a_cancelled_invitation_is_over_before_and_after_a_claim() {
        let now = Instant::now();
        for claimed in [false, true] {
            let (mut invitation, code) = invitation(now);
            if claimed {
                invitation.claim(&code, key(2), now).unwrap();
            }
            invitation.cancel(now);
            assert_eq!(
                invitation.claim(&code, key(2), now),
                Err(ClaimError::Ended(EndReason::Cancelled))
            );
            assert!(invitation.code(now).is_none());
        }
    }

    #[test]
    fn cancelling_an_ended_invitation_keeps_the_reason() {
        let start = Instant::now();
        let (mut invitation, _) = invitation(start);
        invitation.cancel(start + LIFETIME);
        assert_eq!(
            invitation.state(start + LIFETIME),
            State::Ended(EndReason::Expired)
        );
    }

    #[test]
    fn the_fifth_wrong_code_ends_an_invitation() {
        let now = Instant::now();
        let (mut four, code) = invitation(now);
        for _ in 0..4 {
            assert_eq!(
                four.claim(&wrong(&code), key(2), now),
                Err(ClaimError::WrongCode)
            );
        }
        assert_eq!(four.claim(&code, key(2), now), Ok(()));

        // The limit is the invitation's, not each helper's.
        let (mut five, code) = invitation(now);
        for seed in 2..6 {
            assert_eq!(
                five.claim(&wrong(&code), key(seed), now),
                Err(ClaimError::WrongCode)
            );
        }
        let ended = ClaimError::Ended(EndReason::TooManyWrongCodes);
        assert_eq!(five.claim(&wrong(&code), key(6), now), Err(ended));
        assert_eq!(five.claim(&code, key(2), now), Err(ended));
    }

    #[test]
    fn a_host_cannot_claim_its_own_invitation() {
        let now = Instant::now();
        let (mut invitation, code) = invitation(now);
        assert_eq!(invitation.host(), key(1));
        assert_eq!(
            invitation.claim(&code, key(1), now),
            Err(ClaimError::HostKey)
        );
        // The refusal does not use up the code.
        assert_eq!(invitation.claim(&code, key(2), now), Ok(()));
    }

    #[test]
    fn an_invitation_never_prints_its_code() {
        let now = Instant::now();
        let (mut invitation, code) = invitation(now);
        let text = code.reveal();
        let error = invitation.claim(&wrong(&code), key(2), now).unwrap_err();
        let printed = format!("{invitation:?} {error} {error:?}");
        assert!(printed.contains("InvitationCode(***)"));
        for part in [&text, &text.replace('-', ""), &text[..5], &text[6..]] {
            assert!(!printed.contains(part));
        }
    }
}
