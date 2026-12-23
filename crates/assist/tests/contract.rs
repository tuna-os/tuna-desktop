//! The invitation contract through the public API only (#1825, ADR 0022).
//! desktop-proofs runs these by name and records G-ASSIST-*.

use std::time::Instant;

use p2panda_core::{SigningKey, VerifyingKey};
use tuna_assist::{
    ClaimError, EndReason, Invitation, InvitationCode, State, LIFETIME, MAX_WRONG_CODES,
};

fn key(seed: u8) -> VerifyingKey {
    SigningKey::from_bytes(&[seed; 32]).verifying_key()
}

/// A host's invitation, and its code as the helper typed it.
fn invite(now: Instant) -> (Invitation, InvitationCode) {
    let mut invitation = Invitation::new(key(1), now).unwrap();
    let shown = invitation.code(now).unwrap().reveal();
    let typed = shown.to_lowercase().replace('-', " ").parse().unwrap();
    (invitation, typed)
}

#[test]
fn a_valid_claim_binds_exactly_one_helper() {
    let now = Instant::now();
    let (mut invitation, code) = invite(now);
    assert_eq!(invitation.claim(&code, key(2), now), Ok(()));
    for helper in [key(2), key(3)] {
        assert_eq!(
            invitation.claim(&code, helper, now),
            Err(ClaimError::AlreadyClaimed)
        );
    }
    assert_eq!(invitation.state(now), State::Claimed(key(2)));
}

#[test]
fn an_expired_or_cancelled_invitation_refuses_a_claim() {
    let now = Instant::now();
    let (mut expired, code) = invite(now);
    assert_eq!(
        expired.claim(&code, key(2), now + LIFETIME),
        Err(ClaimError::Ended(EndReason::Expired))
    );

    let (mut cancelled, code) = invite(now);
    cancelled.cancel(now);
    assert_eq!(
        cancelled.claim(&code, key(2), now),
        Err(ClaimError::Ended(EndReason::Cancelled))
    );
}

#[test]
fn repeated_wrong_codes_end_the_invitation() {
    let now = Instant::now();
    let (mut invitation, code) = invite(now);
    let first = if code.reveal().starts_with('0') {
        "1"
    } else {
        "0"
    };
    let guess = (first.to_owned() + &code.reveal()[1..]).parse().unwrap();
    for _ in 0..MAX_WRONG_CODES {
        assert!(invitation.claim(&guess, key(2), now).is_err());
    }
    assert_eq!(
        invitation.claim(&code, key(2), now),
        Err(ClaimError::Ended(EndReason::TooManyWrongCodes))
    );
}
