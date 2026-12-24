use p2panda_core::SigningKey;

use super::*;
use crate::invitation::{EndReason, State, LIFETIME, MAX_ATTEMPTS};

const HOST: Endpoints = Endpoints {
    own: [0xa1; 32],
    peer: [0xb2; 32],
};
const HELPER: Endpoints = Endpoints {
    own: [0xb2; 32],
    peer: [0xa1; 32],
};
const CODE: &str = "01ABC-DEFGH";
const WRONG: &str = "01ABC-DEFGJ";
/// The length of each message.
const LENGTHS: [usize; 6] = [65, 48, 64, 96, 96, 64];

type Outcome = Result<Paired, PairingError>;

fn signer(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn key(seed: u8) -> VerifyingKey {
    signer(seed).verifying_key()
}

fn invitation(now: Instant) -> Invitation {
    Invitation::with_code(key(1), CODE.parse().unwrap(), now).unwrap()
}

fn entropy(nonce: u8, scalar: u8) -> Entropy {
    Entropy {
        nonce: [nonce; 16],
        scalar: Zeroizing::new(vec![scalar; 64]),
    }
}

/// One scripted run. `network` may change each message on its way, and
/// `before` runs before each message is read (1 to 6) with the time to use.
struct Script<'a> {
    code: &'a str,
    seed: u8,
    now: Instant,
    network: &'a mut dyn FnMut(usize, &mut Vec<u8>),
    before: &'a mut dyn FnMut(usize, &mut Invitation) -> Duration,
}

/// The host's and the helper's outcome. A side that is still waiting when the
/// other one stops has none.
#[derive(Debug)]
struct Outcomes {
    host: Option<Outcome>,
    helper: Option<Outcome>,
}

impl Outcomes {
    fn error(&self) -> PairingError {
        match (self.host, self.helper) {
            (Some(Err(error)), None) | (None, Some(Err(error))) => error,
            (Some(Ok(_)), Some(Err(error))) => error,
            other => panic!("no single error: {other:?}"),
        }
    }
}

impl Script<'_> {
    fn play(self, invitation: &mut Invitation) -> Outcomes {
        let mut outcomes = Outcomes {
            host: None,
            helper: None,
        };
        macro_rules! step {
            ($side:ident, $step:expr) => {
                match $step {
                    Ok(next) => next,
                    Err(error) => {
                        outcomes.$side = Some(Err(error));
                        return outcomes;
                    }
                }
            };
        }
        let Self {
            code,
            seed,
            now: start,
            network,
            before,
        } = self;
        let id = invitation.id();
        let code = code.parse().unwrap();
        let (helper, mut message) =
            step!(helper, Helper::start(code, id, HELPER, key(seed), start));
        network(1, &mut message);
        let now = start + before(1, invitation);
        let (host, mut message) = step!(host, Host::start(invitation, HOST, &message, now));
        network(2, &mut message);
        let now = start + before(2, invitation);
        let (helper, mut message) = step!(helper, helper.receive(&message, now));
        network(3, &mut message);
        let now = start + before(3, invitation);
        let (host, mut message) = step!(host, host.receive(invitation, &message, now));
        network(4, &mut message);
        let now = start + before(4, invitation);
        let helper = step!(helper, helper.receive(&message, now));
        let signature = signer(seed).sign(&helper.request().signed_bytes(&key(seed)));
        let (helper, mut message) = step!(helper, helper.sign(&signature, now));
        network(5, &mut message);
        let now = start + before(5, invitation);
        let host = step!(host, host.receive(invitation, &message, now));
        let signature = signer(1).sign(&host.request().signed_bytes(&key(1)));
        let (paired, mut message) = step!(host, host.sign(invitation, &signature, now));
        outcomes.host = Some(Ok(paired));
        network(6, &mut message);
        let now = start + before(6, invitation);
        outcomes.helper = Some(helper.receive(&message, now));
        outcomes
    }
}

/// A run in which only the messages change.
fn play(
    invitation: &mut Invitation,
    code: &str,
    now: Instant,
    network: &mut dyn FnMut(usize, &mut Vec<u8>),
) -> Outcomes {
    Script {
        code,
        seed: 2,
        now,
        network,
        before: &mut |_, _| Duration::ZERO,
    }
    .play(invitation)
}

/// The six messages of a good run.
fn record(invitation: &mut Invitation, now: Instant) -> Vec<Vec<u8>> {
    let mut messages = Vec::new();
    let outcomes = play(invitation, CODE, now, &mut |_, message| {
        messages.push(message.clone());
    });
    assert_eq!(outcomes.helper, Some(Ok(Paired { peer: key(1) })));
    messages
}

/// Both sides, just before the host reads message 3.
fn until_confirmation(
    invitation: &mut Invitation,
    code: &str,
    now: Instant,
) -> Result<(HelperAwaitingHost, Host, Vec<u8>), PairingError> {
    let code = code.parse().unwrap();
    let (helper, message) = Helper::start(code, invitation.id(), HELPER, key(2), now)?;
    let (host, message) = Host::start(invitation, HOST, &message, now)?;
    let (helper, message) = helper.receive(&message, now)?;
    Ok((helper, host, message))
}

/// Both sides, just before the host reads message 5.
fn until_identity(
    invitation: &mut Invitation,
    now: Instant,
) -> (HelperAwaitingClaim, HostAwaitingIdentity, Vec<u8>) {
    let (helper, host, message) = until_confirmation(invitation, CODE, now).unwrap();
    let (host, message) = host.receive(invitation, &message, now).unwrap();
    let helper = helper.receive(&message, now).unwrap();
    let signature = signer(2).sign(&helper.request().signed_bytes(&key(2)));
    let (helper, message) = helper.sign(&signature, now).unwrap();
    (helper, host, message)
}

/// How many more runs may begin, by using them up.
fn attempts_left(invitation: &mut Invitation, now: Instant) -> u8 {
    (0..)
        .take_while(|&n| invitation.begin([0xf0 + n; 16], now).is_ok())
        .count()
        .try_into()
        .unwrap()
}

#[test]
fn a_pairing_gives_each_side_the_others_identity_key() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let messages = record(&mut invitation, now);
    assert_eq!(invitation.state(now), State::Claimed(key(2)));
    let lengths: Vec<_> = messages.iter().map(Vec::len).collect();
    assert_eq!(lengths, LENGTHS);
}

#[test]
fn a_wrong_code_fails_at_key_confirmation_and_spends_an_attempt() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let mut last = 0;
    let outcomes = play(&mut invitation, WRONG, now, &mut |n, _| last = n);
    assert_eq!(outcomes.host, Some(Err(PairingError::WrongCode)));
    // The host says nothing after message 2, and does not name itself.
    assert_eq!(last, 3);
    assert_eq!(attempts_left(&mut invitation, now), MAX_ATTEMPTS - 1);
}

#[test]
fn a_false_host_without_the_code_is_refused_by_the_helper() {
    let now = Instant::now();
    let mut real = invitation(now);
    let (helper, _host, _) = until_confirmation(&mut real, CODE, now).unwrap();
    let guess = [&[0; 64], key(1).as_bytes().as_slice()].concat();
    assert_eq!(
        helper.receive(&guess, now).unwrap_err(),
        PairingError::WrongCode
    );
}

#[test]
fn a_reflected_share_is_refused_by_both_sides() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let start = |entropy| {
        let code = CODE.parse().unwrap();
        Helper::start_with(entropy, code, invitation.id(), HELPER, key(2), now).unwrap()
    };
    let (helper, first) = start(entropy(1, 7));
    let reflected = [&[9; 16], &first[33..]].concat();
    assert_eq!(
        helper.receive(&reflected, now).unwrap_err(),
        PairingError::Reflected
    );
    // The same scalar gives the host the share it just received.
    let error = Host::start_with(entropy(2, 7), &mut invitation, HOST, &first, now).unwrap_err();
    assert_eq!(error, PairingError::Reflected);
}

#[test]
fn a_confirmation_tag_sent_back_to_its_sender_is_refused() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let mut tag = Vec::new();
    let outcomes = play(&mut invitation, CODE, now, &mut |n, message| match n {
        3 => tag = message.clone(),
        4 => message[..64].copy_from_slice(&tag),
        _ => {}
    });
    assert_eq!(outcomes.helper, Some(Err(PairingError::WrongCode)));
    assert_eq!(outcomes.host, None);

    // And the host's own tag, if it could ever come back as message 3.
    let (_, host, _) = until_confirmation(&mut invitation, CODE, now).unwrap();
    let own = host.host_tag.to_vec();
    assert_eq!(
        host.receive(&mut invitation, &own, now).unwrap_err(),
        PairingError::WrongCode
    );
}

#[test]
fn a_reflected_endpoint_key_is_refused_before_anything_is_spent() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let same = Endpoints {
        own: [7; 32],
        peer: [7; 32],
    };
    let code = CODE.parse().unwrap();
    let error = Helper::start(code, invitation.id(), same, key(2), now).unwrap_err();
    assert_eq!(error, PairingError::Reflected);
    let code = CODE.parse().unwrap();
    let (_, message) = Helper::start(code, invitation.id(), HELPER, key(2), now).unwrap();
    let error = Host::start(&mut invitation, same, &message, now).unwrap_err();
    assert_eq!(error, PairingError::Reflected);
    assert_eq!(attempts_left(&mut invitation, now), MAX_ATTEMPTS);
}

#[test]
fn a_reflected_identity_key_is_refused_by_both_sides() {
    let now = Instant::now();
    // The helper uses the host's identity key, and can even sign with it.
    let mut own = invitation(now);
    let outcomes = Script {
        code: CODE,
        seed: 1,
        now,
        network: &mut |_, _| {},
        before: &mut |_, _| Duration::ZERO,
    }
    .play(&mut own);
    assert_eq!(outcomes.helper, Some(Err(PairingError::Reflected)));

    let mut invitation = invitation(now);
    let (_, host, mut message) = until_identity(&mut invitation, now);
    message[..32].copy_from_slice(key(1).as_bytes());
    assert_eq!(
        host.receive(&mut invitation, &message, now).unwrap_err(),
        PairingError::Reflected
    );
    assert_eq!(invitation.state(now), State::Waiting);
}

#[test]
fn different_endpoint_keys_on_the_two_sides_never_pair() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    for endpoints in [
        Endpoints {
            own: [0xc3; 32],
            ..HELPER
        },
        Endpoints {
            peer: [0xc3; 32],
            ..HELPER
        },
    ] {
        let code = CODE.parse().unwrap();
        let (helper, message) =
            Helper::start(code, invitation.id(), endpoints, key(2), now).unwrap();
        let (host, message) = Host::start(&mut invitation, HOST, &message, now).unwrap();
        let (_, message) = helper.receive(&message, now).unwrap();
        assert_eq!(
            host.receive(&mut invitation, &message, now).unwrap_err(),
            PairingError::WrongCode
        );
    }
}

#[test]
fn a_swapped_identity_key_is_refused_by_both_sides() {
    let now = Instant::now();
    // The host's key in message 4: the helper then signs for another host.
    let mut first = invitation(now);
    let outcomes = play(&mut first, CODE, now, &mut |n, message| {
        if n == 4 {
            message[64..].copy_from_slice(key(9).as_bytes());
        }
    });
    assert_eq!(outcomes.host, Some(Err(PairingError::BadSignature)));
    // The helper's key in message 5.
    let mut second = invitation(now);
    let outcomes = play(&mut second, CODE, now, &mut |n, message| {
        if n == 5 {
            message[..32].copy_from_slice(key(9).as_bytes());
        }
    });
    assert_eq!(outcomes.host, Some(Err(PairingError::BadSignature)));
    assert_eq!(second.state(now), State::Waiting);
    // A host that names a key it does not hold, and signs with its own.
    let mut third = invitation(now);
    let (helper, _host, _) = until_confirmation(&mut third, CODE, now).unwrap();
    let named = [helper.host_tag.as_slice(), key(9).as_bytes()].concat();
    let helper = helper.receive(&named, now).unwrap();
    let signature = signer(2).sign(&helper.request().signed_bytes(&key(2)));
    let (helper, _) = helper.sign(&signature, now).unwrap();
    let forged = signer(1).sign(&helper.expected.signed_bytes(&key(9)));
    assert_eq!(
        helper.receive(&forged.to_bytes(), now).unwrap_err(),
        PairingError::BadSignature
    );
}

#[test]
fn a_change_to_any_byte_of_any_message_is_refused() {
    let now = Instant::now();
    let check = |number: usize, at: usize| {
        let mut invitation = invitation(now);
        let outcomes = play(&mut invitation, CODE, now, &mut |n, message| {
            if n == number {
                message[at] ^= 0x10;
            }
        });
        let place = format!("message {number}, byte {at}: {outcomes:?}");
        assert!(!matches!(outcomes.helper, Some(Ok(_))), "{place}");
        if number == 6 {
            // Only the helper can notice: the host has already claimed.
            assert_eq!(outcomes.error(), PairingError::BadSignature, "{place}");
        } else {
            assert!(!matches!(outcomes.host, Some(Ok(_))), "{place}");
            assert_eq!(invitation.state(now), State::Waiting, "{place}");
        }
    };
    // Hundreds of handshakes: one thread for each message.
    std::thread::scope(|scope| {
        for (number, len) in (1..).zip(LENGTHS) {
            scope.spawn(move || (0..len).for_each(|at| check(number, at)));
        }
    });
}

#[test]
fn a_changed_nonce_is_caught_by_key_confirmation() {
    let now = Instant::now();
    for (number, at) in [(1, 17), (2, 0)] {
        let mut invitation = invitation(now);
        let outcomes = play(&mut invitation, CODE, now, &mut |n, message| {
            if n == number {
                message[at] ^= 1;
            }
        });
        assert_eq!(outcomes.host, Some(Err(PairingError::WrongCode)));
    }
}

#[test]
fn an_invalid_or_identity_share_is_refused_and_spends_the_attempt() {
    let now = Instant::now();
    let mut invalid = [0xff; 32];
    for share in [&mut invalid, &mut [0; 32]] {
        for number in [1, 2] {
            let mut invitation = invitation(now);
            let outcomes = play(&mut invitation, CODE, now, &mut |n, message| {
                if n == number {
                    let at = message.len() - 32;
                    message[at..].copy_from_slice(share);
                }
            });
            assert_eq!(outcomes.error(), PairingError::BadShare);
            assert_eq!(attempts_left(&mut invitation, now), MAX_ATTEMPTS - 1);
        }
    }
}

#[test]
fn a_replayed_message_is_refused() {
    let now = Instant::now();
    let mut first = invitation(now);
    let old = record(&mut first, now);
    // Message 1 of a finished run, to another invitation.
    let mut other = invitation(now);
    assert_eq!(
        Host::start(&mut other, HOST, &old[0], now).unwrap_err(),
        PairingError::OtherInvitation
    );
    // Message 1 of a run of the same invitation, while it still waits.
    let mut again = Vec::new();
    play(&mut other, WRONG, now, &mut |n, message| {
        if n == 1 {
            again = message.clone();
        }
    });
    assert_eq!(
        Host::start(&mut other, HOST, &again, now).unwrap_err(),
        PairingError::Begin(BeginError::ReusedNonce)
    );
    assert_eq!(attempts_left(&mut other, now), MAX_ATTEMPTS - 1);

    // Every later message of an old run, in a new one.
    for number in 2..=6 {
        let mut invitation = invitation(now);
        let outcomes = play(&mut invitation, CODE, now, &mut |n, message| {
            if n == number {
                message.clone_from(&old[n - 1]);
            }
        });
        let expected = match number {
            2..=4 => PairingError::WrongCode,
            _ => PairingError::BadSignature,
        };
        assert_eq!(outcomes.error(), expected, "message {number}");
    }
}

#[test]
fn a_reused_helper_nonce_is_refused_even_with_a_new_share() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let start = |scalar| {
        let code = CODE.parse().unwrap();
        let id = invitation.id();
        Helper::start_with(entropy(1, scalar), code, id, HELPER, key(2), now)
            .unwrap()
            .1
    };
    let (first, second) = (start(1), start(2));
    assert_ne!(first, second);
    drop(Host::start(&mut invitation, HOST, &first, now).unwrap());
    assert_eq!(
        Host::start(&mut invitation, HOST, &second, now).unwrap_err(),
        PairingError::Begin(BeginError::ReusedNonce)
    );
    assert_eq!(attempts_left(&mut invitation, now), MAX_ATTEMPTS - 1);
}

#[test]
fn each_run_of_an_invitation_has_its_own_session_identifier() {
    let now = Instant::now();
    let id = invitation(now).id();
    let start = |nonce| {
        let code = CODE.parse().unwrap();
        // The same scalar: only the nonce can make the shares differ.
        Helper::start_with(entropy(nonce, 7), code, id, HELPER, key(2), now).unwrap()
    };
    let ((first, message), (second, other)) = (start(1), start(2));
    assert_eq!(first.run.sid(), [id, [1; 16]].concat());
    assert_ne!(first.run.sid(), second.run.sid());
    assert_ne!(message[33..], other[33..]);

    // Without injected values, the system's random source makes them differ.
    let start = || {
        let code = CODE.parse().unwrap();
        Helper::start(code, id, HELPER, key(2), now).unwrap().0
    };
    assert_ne!(start().run.sid(), start().run.sid());
}

#[test]
fn a_run_dropped_at_any_step_spends_its_attempt() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let (_, host, _) = until_confirmation(&mut invitation, CODE, now).unwrap();
    drop(host);
    let (_, host, _) = until_identity(&mut invitation, now);
    drop(host);
    let (_, host, message) = until_identity(&mut invitation, now);
    drop(host.receive(&mut invitation, &message, now).unwrap());
    assert_eq!(invitation.state(now), State::Waiting);
    assert_eq!(attempts_left(&mut invitation, now), MAX_ATTEMPTS - 3);
    assert_eq!(
        invitation.state(now),
        State::Ended(EndReason::TooManyWrongCodes)
    );
}

#[test]
fn a_third_pairing_at_once_is_refused_without_spending_an_attempt() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let first = until_confirmation(&mut invitation, CODE, now).unwrap();
    let second = until_confirmation(&mut invitation, CODE, now).unwrap();
    for _ in 0..=MAX_ATTEMPTS {
        assert_eq!(
            until_confirmation(&mut invitation, CODE, now).unwrap_err(),
            PairingError::Begin(BeginError::Busy)
        );
    }
    drop((first, second));
    assert_eq!(attempts_left(&mut invitation, now), MAX_ATTEMPTS - 2);
}

#[test]
fn the_last_pending_pairing_can_still_claim_after_five_attempts() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let (helper, host, message) = until_identity(&mut invitation, now);
    for _ in 1..MAX_ATTEMPTS {
        let outcomes = play(&mut invitation, WRONG, now, &mut |_, _| {});
        assert_eq!(outcomes.error(), PairingError::WrongCode);
    }
    assert_eq!(
        until_confirmation(&mut invitation, CODE, now).unwrap_err(),
        PairingError::Begin(BeginError::NoAttemptsLeft)
    );
    let host = host.receive(&mut invitation, &message, now).unwrap();
    let signature = signer(1).sign(&host.request().signed_bytes(&key(1)));
    let (paired, message) = host.sign(&mut invitation, &signature, now).unwrap();
    assert_eq!(paired.peer(), key(2));
    assert_eq!(helper.receive(&message, now).unwrap().peer(), key(1));
}

#[test]
fn the_first_of_two_pairings_to_finish_claims_the_invitation() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let (_, host, message) = until_identity(&mut invitation, now);
    let late = host.receive(&mut invitation, &message, now).unwrap();
    record(&mut invitation, now);
    let signature = signer(1).sign(&late.request().signed_bytes(&key(1)));
    assert_eq!(
        late.sign(&mut invitation, &signature, now).unwrap_err(),
        PairingError::Claim(ClaimError::AlreadyClaimed)
    );
    assert_eq!(invitation.state(now), State::Claimed(key(2)));
}

#[test]
fn an_invitation_that_ends_during_a_run_stops_it_at_every_step() {
    let start = Instant::now();
    for number in [3, 5] {
        let mut cancelled = invitation(start);
        let outcomes = Script {
            code: CODE,
            seed: 2,
            now: start,
            network: &mut |_, _| {},
            before: &mut |n, invitation| {
                if n == number {
                    invitation.cancel(start);
                }
                Duration::ZERO
            },
        }
        .play(&mut cancelled);
        assert_eq!(
            outcomes.host,
            Some(Err(PairingError::Claim(ClaimError::Ended(
                EndReason::Cancelled
            ))))
        );

        // Begun one second before the end, so far from the run's own limit.
        let mut expired = invitation(start);
        let begun = start + LIFETIME - Duration::from_secs(1);
        let outcomes = Script {
            code: CODE,
            seed: 2,
            now: begun,
            network: &mut |_, _| {},
            before: &mut |n, _| Duration::from_secs(u64::from(n >= number)),
        }
        .play(&mut expired);
        assert_eq!(
            outcomes.host,
            Some(Err(PairingError::Claim(ClaimError::Ended(
                EndReason::Expired
            ))))
        );
    }
    // While the host's own signature is being made.
    let mut invitation = invitation(start);
    let (_, host, message) = until_identity(&mut invitation, start);
    let host = host.receive(&mut invitation, &message, start).unwrap();
    let signature = signer(1).sign(&host.request().signed_bytes(&key(1)));
    invitation.cancel(start);
    assert_eq!(
        host.sign(&mut invitation, &signature, start).unwrap_err(),
        PairingError::Claim(ClaimError::Ended(EndReason::Cancelled))
    );
}

#[test]
fn a_run_is_refused_ten_seconds_after_it_began_at_every_step() {
    let start = Instant::now();
    let limit = Duration::from_secs(10);
    // The host's run begins with message 1, so only later messages are late.
    for number in 2..=6 {
        for (delay, late) in [(limit - Duration::from_nanos(1), false), (limit, true)] {
            let mut invitation = invitation(start);
            let outcomes = Script {
                code: CODE,
                seed: 2,
                now: start,
                network: &mut |_, _| {},
                before: &mut |n, _| if n >= number { delay } else { Duration::ZERO },
            }
            .play(&mut invitation);
            if late {
                assert_eq!(outcomes.error(), PairingError::TimedOut, "{number}");
            } else {
                assert!(matches!(outcomes.helper, Some(Ok(_))), "{number}");
            }
        }
    }
    // While either side's own signature is being made.
    let mut invitation = invitation(start);
    let (helper, host, message) = until_confirmation(&mut invitation, CODE, start).unwrap();
    let (_host, message) = host.receive(&mut invitation, &message, start).unwrap();
    let helper = helper.receive(&message, start).unwrap();
    let signature = signer(2).sign(&helper.request().signed_bytes(&key(2)));
    assert_eq!(
        helper.sign(&signature, start + limit).unwrap_err(),
        PairingError::TimedOut
    );
    let (_, host, message) = until_identity(&mut invitation, start);
    let host = host.receive(&mut invitation, &message, start).unwrap();
    let signature = signer(1).sign(&host.request().signed_bytes(&key(1)));
    assert_eq!(
        host.sign(&mut invitation, &signature, start + limit)
            .unwrap_err(),
        PairingError::TimedOut
    );
    assert_eq!(invitation.state(start), State::Waiting);
}

#[test]
fn a_weak_identity_key_is_refused_by_both_sides() {
    // The identity point as a public key. With R the identity and S zero, the
    // equation S*B = R + k*A holds for every message, so a verifier that is
    // not strict accepts this signature for anything.
    let mut point = [0; 32];
    point[0] = 1;
    let mut signature = [0; 64];
    signature[..32].copy_from_slice(&point);
    let weak = VerifyingKey::from_bytes(&point).unwrap();

    let now = Instant::now();
    let mut invitation = invitation(now);
    let (_, host, _) = until_identity(&mut invitation, now);
    let message = [point.as_slice(), &signature].concat();
    assert_eq!(
        host.receive(&mut invitation, &message, now).unwrap_err(),
        PairingError::BadSignature
    );
    assert_eq!(invitation.state(now), State::Waiting);

    let (helper, _host, _) = until_confirmation(&mut invitation, CODE, now).unwrap();
    let message = [helper.host_tag.as_slice(), weak.as_bytes()].concat();
    let helper = helper.receive(&message, now).unwrap();
    let own = signer(2).sign(&helper.request().signed_bytes(&key(2)));
    let (helper, _) = helper.sign(&own, now).unwrap();
    assert_eq!(
        helper.receive(&signature, now).unwrap_err(),
        PairingError::BadSignature
    );
}

#[test]
fn a_signature_that_is_not_our_own_is_never_sent() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let (helper, host, message) = until_confirmation(&mut invitation, CODE, now).unwrap();
    let (_host, message) = host.receive(&mut invitation, &message, now).unwrap();
    let helper = helper.receive(&message, now).unwrap();
    let foreign = signer(9).sign(&helper.request().signed_bytes(&key(2)));
    assert_eq!(
        helper.sign(&foreign, now).unwrap_err(),
        PairingError::BadOwnSignature
    );

    let (_, host, message) = until_identity(&mut invitation, now);
    let host = host.receive(&mut invitation, &message, now).unwrap();
    let foreign = signer(9).sign(&host.request().signed_bytes(&key(1)));
    assert_eq!(
        host.sign(&mut invitation, &foreign, now).unwrap_err(),
        PairingError::BadOwnSignature
    );
    assert_eq!(invitation.state(now), State::Waiting);
}

#[test]
fn a_run_cannot_go_on_with_another_invitation() {
    let now = Instant::now();
    let mut ours = invitation(now);
    let mut other = invitation(now);
    let (_, host, message) = until_confirmation(&mut ours, CODE, now).unwrap();
    assert_eq!(
        host.receive(&mut other, &message, now).unwrap_err(),
        PairingError::Claim(ClaimError::OtherInvitation)
    );
}

#[test]
fn an_oversized_or_truncated_message_is_refused_at_every_step() {
    let now = Instant::now();
    for (number, len) in (1..).zip(LENGTHS) {
        for (new_len, expected) in [
            (0, PairingError::Malformed),
            (len - 1, PairingError::Malformed),
            (len + 1, PairingError::Malformed),
            (MAX_MESSAGE_LEN, PairingError::Malformed),
            (MAX_MESSAGE_LEN + 1, PairingError::TooLong),
        ] {
            let mut invitation = invitation(now);
            let outcomes = play(&mut invitation, CODE, now, &mut |n, message| {
                if n == number {
                    message.resize(new_len, 0);
                }
            });
            assert_eq!(outcomes.error(), expected, "message {number}, {new_len}");
            if number == 1 {
                assert_eq!(attempts_left(&mut invitation, now), MAX_ATTEMPTS);
            }
        }
    }
}

#[test]
fn an_unknown_version_or_invitation_spends_no_attempt() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    for (at, expected) in [
        (0, PairingError::UnknownVersion),
        (1, PairingError::OtherInvitation),
        (16, PairingError::OtherInvitation),
    ] {
        let outcomes = play(&mut invitation, CODE, now, &mut |n, message| {
            if n == 1 {
                message[at] ^= 2;
            }
        });
        assert_eq!(outcomes.host, Some(Err(expected)));
    }
    assert_eq!(attempts_left(&mut invitation, now), MAX_ATTEMPTS);
}

/// Every error there is.
fn all_errors() -> Vec<PairingError> {
    let reasons = [
        EndReason::Cancelled,
        EndReason::Expired,
        EndReason::TooManyWrongCodes,
    ];
    let mut errors = vec![
        PairingError::RandomSource(RandomSourceError),
        PairingError::TooLong,
        PairingError::Malformed,
        PairingError::UnknownVersion,
        PairingError::OtherInvitation,
        PairingError::Reflected,
        PairingError::BadShare,
        PairingError::WrongCode,
        PairingError::BadSignature,
        PairingError::BadOwnSignature,
        PairingError::TimedOut,
        PairingError::Refused,
        PairingError::Begin(BeginError::ReusedNonce),
        PairingError::Begin(BeginError::Busy),
        PairingError::Begin(BeginError::NoAttemptsLeft),
        PairingError::Begin(BeginError::AlreadyClaimed),
        PairingError::Claim(ClaimError::OtherInvitation),
        PairingError::Claim(ClaimError::HostKey),
        PairingError::Claim(ClaimError::AlreadyClaimed),
    ];
    errors.extend(reasons.map(|reason| PairingError::Begin(BeginError::Ended(reason))));
    errors.extend(reasons.map(|reason| PairingError::Claim(ClaimError::Ended(reason))));
    errors
}

#[test]
fn the_peer_gets_the_same_refusal_for_every_cause() {
    for error in all_errors() {
        assert_eq!(error.refusal(), [0], "{error:?}");
    }
    // The peer recognises it at every step after message 1.
    let now = Instant::now();
    for number in 2..=6 {
        let mut invitation = invitation(now);
        let outcomes = play(&mut invitation, CODE, now, &mut |n, message| {
            if n == number {
                *message = PairingError::WrongCode.refusal().to_vec();
            }
        });
        assert_eq!(outcomes.error(), PairingError::Refused, "message {number}");
    }
}

#[test]
fn no_secret_is_in_debug_output_or_errors() {
    let now = Instant::now();
    let mut invitation = invitation(now);
    let code = CODE.parse().unwrap();
    let (helper, message) = Helper::start(code, invitation.id(), HELPER, key(2), now).unwrap();
    assert_eq!(format!("{helper:?}"), "Helper { .. }");
    let (host, message) = Host::start(&mut invitation, HOST, &message, now).unwrap();
    assert_eq!(format!("{host:?}"), "Host { .. }");
    let (helper, message) = helper.receive(&message, now).unwrap();
    assert_eq!(format!("{helper:?}"), "HelperAwaitingHost { .. }");
    let (host, message) = host.receive(&mut invitation, &message, now).unwrap();
    assert_eq!(format!("{host:?}"), "HostAwaitingIdentity { .. }");
    let helper = helper.receive(&message, now).unwrap();
    assert_eq!(format!("{helper:?}"), "HelperSigning { .. }");

    for error in all_errors() {
        let printed = format!("{error} {error:?}");
        for part in [CODE, "01ABC", "DEFGH"] {
            assert!(!printed.contains(part), "{printed}");
        }
    }
}

/// A random source that fails, as a broken system's does.
struct Broken;

impl TryRng for Broken {
    type Error = fmt::Error;

    fn try_next_u32(&mut self) -> Result<u32, fmt::Error> {
        Err(fmt::Error)
    }

    fn try_next_u64(&mut self) -> Result<u64, fmt::Error> {
        Err(fmt::Error)
    }

    fn try_fill_bytes(&mut self, _: &mut [u8]) -> Result<(), fmt::Error> {
        Err(fmt::Error)
    }
}

impl TryCryptoRng for Broken {}

#[test]
fn a_failed_random_source_is_an_error_and_never_a_weaker_one() {
    assert_eq!(Entropy::draw(&mut Broken).err(), Some(RandomSourceError));

    // pakery must take exactly the bytes that were drawn for it.
    let now = Instant::now();
    for len in [63, 65] {
        let mut entropy = entropy(1, 7);
        entropy.scalar.resize(len, 7);
        let code = CODE.parse().unwrap();
        assert_eq!(
            Helper::start_with(entropy, code, [0; 16], HELPER, key(2), now).unwrap_err(),
            PairingError::RandomSource(RandomSourceError)
        );
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The values in ADR 0023. They were computed outside this crate, with
/// Python's hashlib and hmac.
#[test]
fn the_handshake_hash_and_confirmation_tags_match_fixed_values() {
    let sid = [[0x11; 16], [0x22; 16]].concat();
    let (host_nonce, helper_share, host_share) = ([0x33; 16], [0x44; 32], [0x55; 32]);
    assert_eq!(
        hex(&handshake_hash(
            &sid,
            &host_nonce,
            &helper_share,
            &host_share
        )),
        "9c866f91fda1ab6effae40bf88773f72240560cf0924ca393f620a78a8fa70f2\
         84ea21614ef7bf968c1284c8533bf85e8bf713680334662727352b2d54b21cdc"
    );
    let isk = SharedSecret::new(vec![0x66; 64]);
    for (role, expected) in [
        (
            Role::Helper,
            "836a20666aac499e242c6e8c7e79dcb3385b44110237eb35c8a7e714f7825e7f\
             19f75a9ae5c59a6de2fb405c5abe5f954c88459c5634e6e420b4cc4648b35e5a",
        ),
        (
            Role::Host,
            "d44d49d36feddcda12b6d5e50cb36fed9061b1ab070d9ef5ed2a693b60b62c04\
             af7b1345f6413a7f62e0e4ca09f21614ee91badbe0856f217f87c75843179788",
        ),
    ] {
        let tag = confirmation_tag(&isk, role, &sid, &helper_share, &host_share, &host_nonce);
        assert_eq!(hex(&tag), expected);
    }
}

/// `tuna-identityd` signs these bytes. The fixed values here and in
/// `the_assist_signed_bytes_match_the_pairing_library` in
/// `crates/identityd/src/assist.rs` must match.
#[test]
fn the_signed_bytes_match_fixed_values() {
    let sid = [[0x11; 16], [0x22; 16]].concat();
    let handshake_hash = handshake_hash(&sid, &[0x33; 16], &[0x44; 32], &[0x55; 32]);
    let fields = "101111111111111111111111111111111120a1a1a1a1a1a1a1a1a1a1a1a1a1a1\
                  a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a120b2b2b2b2b2b2b2b2b2b2b2b2b2\
                  b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2409c866f91fda1ab6effae40bf\
                  88773f72240560cf0924ca393f620a78a8fa70f284ea21614ef7bf968c1284c8\
                  533bf85e8bf713680334662727352b2d54b21cdc208a88e3dd7409f195fd52db\
                  2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c208139770ea87d175f56a3\
                  5466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394";
    let prefix = "6f72672e74756e616f732e6173736973742e70616972696e672e76310a";
    for (role, own, peer, role_field) in [
        (Role::Host, 1, 2, "04686f7374"),
        (Role::Helper, 2, 1, "0668656c706572"),
    ] {
        let request = SigningRequest {
            role,
            invitation: [0x11; 16],
            host_endpoint: HOST.own,
            helper_endpoint: HOST.peer,
            handshake_hash,
            peer_identity: key(peer),
        };
        assert_eq!(
            hex(&request.signed_bytes(&key(own))),
            [prefix, role_field, fields].concat()
        );
    }
}
