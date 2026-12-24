use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use p2panda_core::VerifyingKey;
use rand::rngs::SysRng;
use rand::TryRng;

use crate::code::{InvitationCode, RandomSourceError};

/// How long a new invitation can be claimed.
pub const LIFETIME: Duration = Duration::from_secs(10 * 60);
/// How many handshake runs an invitation allows. Each run tests one code, and
/// one that does not claim the invitation counts as a wrong code.
pub const MAX_ATTEMPTS: u8 = 5;
/// How many handshake runs may be in progress at once.
pub const MAX_CONCURRENT_ATTEMPTS: usize = 2;

/// One invitation, kept by the host.
///
/// Only a completed [handshake](crate::Host) can claim it. Each method that
/// depends on time takes `now` from the caller's monotonic clock. Expiry, and
/// the end of the last allowed run, are noticed on such a call and are then
/// final.
#[derive(Debug)]
pub struct Invitation {
    id: [u8; 16],
    host: VerifyingKey,
    expires_at: Instant,
    /// Every pending [`Attempt`] holds a clone.
    runs: Arc<()>,
    inner: Inner,
}

/// The code exists only while the invitation is waiting.
#[derive(Debug)]
enum Inner {
    Waiting {
        code: InvitationCode,
        /// The helper nonce of every attempt spent so far.
        nonces: Vec<[u8; 16]>,
    },
    Claimed(VerifyingKey),
    Ended(EndReason),
}

/// One handshake run in progress against one invitation. It was counted when
/// it began. Dropping it is the same as [`Invitation::fail`].
pub(crate) struct Attempt {
    run: Arc<()>,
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
    /// [`MAX_ATTEMPTS`] runs ended without a claim. A run that broke off
    /// counts, whatever the reason.
    TooManyWrongCodes,
}

impl fmt::Display for EndReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "the invitation was cancelled",
            Self::Expired => "the invitation has expired",
            Self::TooManyWrongCodes => "the invitation ended after too many wrong codes",
        })
    }
}

/// Why a run could not begin. None of these spends an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeginError {
    /// A run of this invitation already used the helper's nonce.
    ReusedNonce,
    /// [`MAX_CONCURRENT_ATTEMPTS`] runs are in progress.
    Busy,
    /// Every attempt is spent, and the last one is still in progress.
    NoAttemptsLeft,
    AlreadyClaimed,
    Ended(EndReason),
}

impl fmt::Display for BeginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReusedNonce => f.write_str("the helper's nonce was already used"),
            Self::Busy => f.write_str("too many pairings are in progress"),
            Self::NoAttemptsLeft => f.write_str("no attempts are left"),
            Self::AlreadyClaimed => f.write_str("the invitation was already claimed"),
            Self::Ended(reason) => reason.fmt(f),
        }
    }
}

impl std::error::Error for BeginError {}

/// Why a run in progress could not go on or claim the invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimError {
    /// The run belongs to another invitation.
    OtherInvitation,
    /// The helper key is the host's own.
    HostKey,
    /// Another run claimed the invitation first.
    AlreadyClaimed,
    Ended(EndReason),
}

impl fmt::Display for ClaimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OtherInvitation => f.write_str("the pairing belongs to another invitation"),
            Self::HostKey => f.write_str("the host cannot claim its own invitation"),
            Self::AlreadyClaimed => f.write_str("the invitation was already claimed"),
            Self::Ended(reason) => reason.fmt(f),
        }
    }
}

impl std::error::Error for ClaimError {}

impl Invitation {
    /// Creates an invitation for `host` that can be claimed for [`LIFETIME`].
    pub fn new(host: VerifyingKey, now: Instant) -> Result<Self, RandomSourceError> {
        // Drawn on its own: the identifier is public, so it must say nothing
        // about the code.
        let mut id = [0; 16];
        SysRng
            .try_fill_bytes(&mut id)
            .map_err(|_| RandomSourceError)?;
        Ok(Self {
            id,
            host,
            expires_at: now + LIFETIME,
            runs: Arc::new(()),
            inner: Inner::Waiting {
                code: InvitationCode::generate()?,
                nonces: Vec::new(),
            },
        })
    }

    /// An invitation with a known code.
    #[cfg(test)]
    pub(crate) fn with_code(
        host: VerifyingKey,
        code: InvitationCode,
        now: Instant,
    ) -> Result<Self, RandomSourceError> {
        let mut invitation = Self::new(host, now)?;
        invitation.inner = Inner::Waiting {
            code,
            nonces: Vec::new(),
        };
        Ok(invitation)
    }

    /// Names this invitation to helpers. It is public and random, and is not
    /// derived from the code.
    pub fn id(&self) -> [u8; 16] {
        self.id
    }

    /// The key of the person who asked for help.
    pub fn host(&self) -> VerifyingKey {
        self.host
    }

    /// The code to show to the host, while the invitation is waiting.
    pub fn code(&mut self, now: Instant) -> Option<&InvitationCode> {
        self.settle(now);
        match &self.inner {
            Inner::Waiting { code, .. } => Some(code),
            Inner::Claimed(_) | Inner::Ended(_) => None,
        }
    }

    pub fn state(&mut self, now: Instant) -> State {
        self.settle(now);
        match self.inner {
            Inner::Waiting { .. } => State::Waiting,
            Inner::Claimed(helper) => State::Claimed(helper),
            Inner::Ended(reason) => State::Ended(reason),
        }
    }

    /// Spends one attempt on a run with this helper nonce, before the host
    /// answers it. The attempt is never given back.
    pub(crate) fn begin(
        &mut self,
        helper_nonce: [u8; 16],
        now: Instant,
    ) -> Result<Attempt, BeginError> {
        self.settle(now);
        let pending = self.pending();
        let nonces = match &mut self.inner {
            Inner::Waiting { nonces, .. } => nonces,
            Inner::Claimed(_) => return Err(BeginError::AlreadyClaimed),
            Inner::Ended(reason) => return Err(BeginError::Ended(*reason)),
        };
        if nonces.contains(&helper_nonce) {
            return Err(BeginError::ReusedNonce);
        }
        if nonces.len() >= usize::from(MAX_ATTEMPTS) {
            return Err(BeginError::NoAttemptsLeft);
        }
        if pending >= MAX_CONCURRENT_ATTEMPTS {
            return Err(BeginError::Busy);
        }
        nonces.push(helper_nonce);
        Ok(Attempt {
            run: Arc::clone(&self.runs),
        })
    }

    /// The code, for the handshake of a run that may still go on.
    pub(crate) fn code_for(
        &mut self,
        attempt: &Attempt,
        now: Instant,
    ) -> Result<&InvitationCode, ClaimError> {
        if !Arc::ptr_eq(&self.runs, &attempt.run) {
            return Err(ClaimError::OtherInvitation);
        }
        self.settle(now);
        match &self.inner {
            Inner::Waiting { code, .. } => Ok(code),
            Inner::Claimed(_) => Err(ClaimError::AlreadyClaimed),
            Inner::Ended(reason) => Err(ClaimError::Ended(*reason)),
        }
    }

    /// Binds the invitation to `helper` and wipes the code. The first call
    /// wins.
    ///
    /// The handshake must have authenticated `helper`: this method cannot
    /// check it. Success is not consent to share anything.
    pub(crate) fn confirm(
        &mut self,
        attempt: Attempt,
        helper: VerifyingKey,
        now: Instant,
    ) -> Result<(), ClaimError> {
        let result = match self.code_for(&attempt, now).map(|_| ()) {
            Ok(()) if helper == self.host => Err(ClaimError::HostKey),
            other => other,
        };
        if result.is_ok() {
            self.inner = Inner::Claimed(helper);
        }
        self.fail(attempt, now);
        result
    }

    /// Ends a run that did not claim the invitation.
    pub(crate) fn fail(&mut self, attempt: Attempt, now: Instant) {
        drop(attempt);
        self.settle(now);
    }

    /// Ends the invitation, claimed or not. One that has already ended keeps
    /// its reason.
    pub fn cancel(&mut self, now: Instant) {
        self.settle(now);
        if !matches!(self.inner, Inner::Ended(_)) {
            self.inner = Inner::Ended(EndReason::Cancelled);
        }
    }

    fn pending(&self) -> usize {
        Arc::strong_count(&self.runs) - 1
    }

    /// Only the wait for a helper expires: a claim made in time stays bound
    /// until it is cancelled. Too many wrong codes end the wait only when no
    /// run is left that could still claim.
    fn settle(&mut self, now: Instant) {
        let Inner::Waiting { nonces, .. } = &self.inner else {
            return;
        };
        if now >= self.expires_at {
            self.inner = Inner::Ended(EndReason::Expired);
        } else if nonces.len() >= usize::from(MAX_ATTEMPTS) && self.pending() == 0 {
            self.inner = Inner::Ended(EndReason::TooManyWrongCodes);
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

    fn invitation(now: Instant) -> Invitation {
        Invitation::new(key(1), now).unwrap()
    }

    /// Begins a run and claims with it, as a handshake does when all is right.
    fn claim(
        invitation: &mut Invitation,
        nonce: u8,
        helper: VerifyingKey,
        now: Instant,
    ) -> Result<(), ClaimError> {
        let attempt = invitation.begin([nonce; 16], now).unwrap();
        invitation.confirm(attempt, helper, now)
    }

    #[test]
    fn an_invitation_identifier_is_random_and_not_the_code() {
        let now = Instant::now();
        let mut first = invitation(now);
        assert_ne!(first.id(), invitation(now).id());
        assert_ne!(first.id(), [0; 16]);
        let id = first.id();
        let code = first.code(now).unwrap();
        assert!(!id.windows(4).any(|part| code.password().starts_with(part)));
    }

    #[test]
    fn an_invitation_code_works_once_even_for_the_same_helper() {
        let now = Instant::now();
        let mut invitation = invitation(now);
        assert_eq!(invitation.state(now), State::Waiting);
        assert_eq!(claim(&mut invitation, 1, key(2), now), Ok(()));
        assert_eq!(
            invitation.begin([2; 16], now).err(),
            Some(BeginError::AlreadyClaimed)
        );
        assert!(invitation.code(now).is_none());
    }

    #[test]
    fn a_second_helper_key_cannot_take_over_an_invitation() {
        let now = Instant::now();
        let mut invitation = invitation(now);
        let late = invitation.begin([1; 16], now).unwrap();
        claim(&mut invitation, 2, key(2), now).unwrap();
        assert_eq!(
            invitation.confirm(late, key(3), now),
            Err(ClaimError::AlreadyClaimed)
        );
        for nonce in 3..=3 + MAX_ATTEMPTS {
            assert_eq!(
                invitation.begin([nonce; 16], now).err(),
                Some(BeginError::AlreadyClaimed)
            );
        }
        assert_eq!(invitation.state(now), State::Claimed(key(2)));
    }

    #[test]
    fn an_invitation_expires_exactly_at_its_lifetime() {
        let start = Instant::now();
        let end = start + Duration::from_secs(600);
        let mut early = invitation(start);
        let attempt = early.begin([1; 16], start).unwrap();
        assert_eq!(
            early.confirm(attempt, key(2), end - Duration::from_nanos(1)),
            Ok(())
        );

        let mut late = invitation(start);
        let attempt = late.begin([1; 16], start).unwrap();
        assert_eq!(
            late.confirm(attempt, key(2), end),
            Err(ClaimError::Ended(EndReason::Expired))
        );
        // Final, even if a caller passes an older time afterwards.
        assert_eq!(late.state(start), State::Ended(EndReason::Expired));
        assert!(late.code(start).is_none());
        assert_eq!(
            late.begin([2; 16], start).err(),
            Some(BeginError::Ended(EndReason::Expired))
        );
    }

    #[test]
    fn a_claimed_invitation_outlives_the_wait_for_a_helper() {
        let start = Instant::now();
        let mut invitation = invitation(start);
        claim(&mut invitation, 1, key(2), start).unwrap();
        assert_eq!(
            invitation.state(start + 2 * LIFETIME),
            State::Claimed(key(2))
        );
    }

    #[test]
    fn a_cancelled_invitation_is_over_before_and_after_a_claim() {
        let now = Instant::now();
        for claimed in [false, true] {
            let mut invitation = invitation(now);
            let pending = invitation.begin([1; 16], now).unwrap();
            if claimed {
                claim(&mut invitation, 2, key(2), now).unwrap();
            }
            invitation.cancel(now);
            assert_eq!(
                invitation.confirm(pending, key(2), now),
                Err(ClaimError::Ended(EndReason::Cancelled))
            );
            assert_eq!(
                invitation.begin([3; 16], now).err(),
                Some(BeginError::Ended(EndReason::Cancelled))
            );
            assert!(invitation.code(now).is_none());
        }
    }

    #[test]
    fn cancelling_an_ended_invitation_keeps_the_reason() {
        let start = Instant::now();
        let mut invitation = invitation(start);
        invitation.cancel(start + LIFETIME);
        assert_eq!(
            invitation.state(start + LIFETIME),
            State::Ended(EndReason::Expired)
        );
    }

    #[test]
    fn the_fifth_failed_attempt_ends_an_invitation() {
        let now = Instant::now();
        let mut four = invitation(now);
        for nonce in 0..4 {
            let attempt = four.begin([nonce; 16], now).unwrap();
            four.fail(attempt, now);
            assert_eq!(four.state(now), State::Waiting);
        }
        assert_eq!(claim(&mut four, 4, key(2), now), Ok(()));

        let mut five = invitation(now);
        for nonce in 0..5 {
            let attempt = five.begin([nonce; 16], now).unwrap();
            five.fail(attempt, now);
        }
        let ended = EndReason::TooManyWrongCodes;
        assert_eq!(five.state(now), State::Ended(ended));
        assert_eq!(
            five.begin([5; 16], now).err(),
            Some(BeginError::Ended(ended))
        );
    }

    #[test]
    fn a_dropped_attempt_counts_as_a_failed_one() {
        let now = Instant::now();
        let mut invitation = invitation(now);
        for nonce in 0..MAX_ATTEMPTS {
            assert_eq!(invitation.state(now), State::Waiting);
            drop(invitation.begin([nonce; 16], now).unwrap());
        }
        assert_eq!(
            invitation.state(now),
            State::Ended(EndReason::TooManyWrongCodes)
        );
    }

    #[test]
    fn a_reused_helper_nonce_is_refused_without_spending_an_attempt() {
        let now = Instant::now();
        let mut invitation = invitation(now);
        drop(invitation.begin([1; 16], now).unwrap());
        for _ in 0..=MAX_ATTEMPTS {
            assert_eq!(
                invitation.begin([1; 16], now).err(),
                Some(BeginError::ReusedNonce)
            );
        }
        for nonce in 2..=4 {
            drop(invitation.begin([nonce; 16], now).unwrap());
        }
        assert_eq!(claim(&mut invitation, 5, key(2), now), Ok(()));
    }

    #[test]
    fn at_most_two_attempts_run_at_once() {
        let now = Instant::now();
        let mut invitation = invitation(now);
        let first = invitation.begin([1; 16], now).unwrap();
        let _second = invitation.begin([2; 16], now).unwrap();
        for _ in 0..=MAX_ATTEMPTS {
            assert_eq!(invitation.begin([3; 16], now).err(), Some(BeginError::Busy));
        }
        // The refusals spent nothing, not even the nonce.
        invitation.fail(first, now);
        assert_eq!(claim(&mut invitation, 3, key(2), now), Ok(()));
    }

    #[test]
    fn five_spent_attempts_wait_for_the_pending_one() {
        let now = Instant::now();
        for claims in [false, true] {
            let mut invitation = invitation(now);
            let pending = invitation.begin([0; 16], now).unwrap();
            for nonce in 1..MAX_ATTEMPTS {
                drop(invitation.begin([nonce; 16], now).unwrap());
            }
            assert_eq!(invitation.state(now), State::Waiting);
            assert_eq!(
                invitation.begin([9; 16], now).err(),
                Some(BeginError::NoAttemptsLeft)
            );
            if claims {
                assert_eq!(invitation.confirm(pending, key(2), now), Ok(()));
                assert_eq!(invitation.state(now), State::Claimed(key(2)));
            } else {
                invitation.fail(pending, now);
                assert_eq!(
                    invitation.state(now),
                    State::Ended(EndReason::TooManyWrongCodes)
                );
            }
        }
    }

    #[test]
    fn an_attempt_of_another_invitation_is_refused() {
        let now = Instant::now();
        let mut ours = invitation(now);
        let mut other = invitation(now);
        let attempt = other.begin([1; 16], now).unwrap();
        assert_eq!(
            ours.confirm(attempt, key(2), now),
            Err(ClaimError::OtherInvitation)
        );
        assert_eq!(ours.state(now), State::Waiting);
        assert_eq!(other.state(now), State::Waiting);
        assert_eq!(other.pending(), 0);
    }

    #[test]
    fn a_host_cannot_claim_its_own_invitation() {
        let now = Instant::now();
        let mut invitation = invitation(now);
        assert_eq!(invitation.host(), key(1));
        assert_eq!(
            claim(&mut invitation, 1, key(1), now),
            Err(ClaimError::HostKey)
        );
        // The refusal does not use up the code.
        assert_eq!(claim(&mut invitation, 2, key(2), now), Ok(()));
    }

    #[test]
    fn an_invitation_never_prints_its_code() {
        let now = Instant::now();
        let mut invitation = invitation(now);
        let text = invitation.code(now).unwrap().reveal();
        let printed = format!("{invitation:?}");
        assert!(printed.contains("InvitationCode(***)"));
        for part in [
            text.as_str(),
            &text.replace('-', ""),
            &text[..5],
            &text[6..],
        ] {
            assert!(!printed.contains(part));
        }
    }
}
