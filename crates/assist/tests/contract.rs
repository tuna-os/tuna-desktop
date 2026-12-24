//! The invitation and pairing contract through the public API only (#1825,
//! ADR 0022 and ADR 0023). desktop-proofs runs these by name and records
//! G-ASSIST-*.

use std::convert::Infallible;
use std::time::{Duration, Instant};

use p2panda_core::{SigningKey, VerifyingKey};
use pakery_cpace::{CpaceError, CpaceInitiator, CpaceMode, CpaceResponder};
use pakery_crypto::suites::CpaceRistretto255;
use rand::{TryCryptoRng, TryRng};
use tuna_assist::{
    BeginError, ClaimError, EndReason, Endpoints, Helper, Host, Invitation, InvitationCode, Paired,
    PairingError, State, LIFETIME, MAX_ATTEMPTS, RUN_LIMIT,
};

const HOST_ENDPOINT: [u8; 32] = [0xa1; 32];
const HELPER_ENDPOINT: [u8; 32] = [0xb2; 32];
const FROM_HOST: Endpoints = Endpoints {
    own: HOST_ENDPOINT,
    peer: HELPER_ENDPOINT,
};
const FROM_HELPER: Endpoints = Endpoints {
    own: HELPER_ENDPOINT,
    peer: HOST_ENDPOINT,
};

fn signer(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn key(seed: u8) -> VerifyingKey {
    signer(seed).verifying_key()
}

/// The invitation of `key(1)`, and its code as the helper typed it.
fn invite(now: Instant) -> (Invitation, String) {
    let mut invitation = Invitation::new(key(1), now).unwrap();
    let shown = invitation.code(now).unwrap().reveal();
    let typed = shown.to_lowercase().replace('-', " ");
    (invitation, typed)
}

fn wrong(typed: &str) -> String {
    let first = if typed.starts_with('0') { "1" } else { "0" };
    first.to_owned() + &typed[1..]
}

/// Changes a message, given its number in ADR 0023's table, on its way.
type Network<'a> = &'a mut dyn FnMut(usize, &mut Vec<u8>);

/// None for a side that was still waiting when the other one stopped.
type Outcome = Option<Result<Paired, PairingError>>;

/// One whole pairing by the helper with identity `seed`. The host's result
/// comes first.
fn pair(
    invitation: &mut Invitation,
    typed: &str,
    seed: u8,
    now: Instant,
    network: Network,
) -> (Outcome, Outcome) {
    let code: InvitationCode = typed.parse().unwrap();
    macro_rules! host {
        ($step:expr) => {
            match $step {
                Ok(next) => next,
                Err(error) => return (Some(Err(error)), None),
            }
        };
    }
    macro_rules! helper {
        ($step:expr) => {
            match $step {
                Ok(next) => next,
                Err(error) => return (None, Some(Err(error))),
            }
        };
    }
    let (helper, mut message) = helper!(Helper::start(
        code,
        invitation.id(),
        FROM_HELPER,
        key(seed),
        now
    ));
    network(1, &mut message);
    let (host, mut message) = host!(Host::start(invitation, FROM_HOST, &message, now));
    network(2, &mut message);
    let (helper, mut message) = helper!(helper.receive(&message, now));
    network(3, &mut message);
    let (host, mut message) = host!(host.receive(invitation, &message, now));
    network(4, &mut message);
    let helper = helper!(helper.receive(&message, now));
    let signature = signer(seed).sign(&helper.request().signed_bytes(&key(seed)));
    let (helper, mut message) = helper!(helper.sign(&signature, now));
    network(5, &mut message);
    let host = host!(host.receive(invitation, &message, now));
    let signature = signer(1).sign(&host.request().signed_bytes(&key(1)));
    let (paired, mut message) = host!(host.sign(invitation, &signature, now));
    network(6, &mut message);
    (Some(Ok(paired)), Some(helper.receive(&message, now)))
}

fn untouched(_: usize, _: &mut Vec<u8>) {}

#[test]
fn a_full_pairing_proves_both_identity_keys() {
    let now = Instant::now();
    let (mut invitation, typed) = invite(now);
    let (host, helper) = pair(&mut invitation, &typed, 2, now, &mut untouched);
    assert_eq!(host.unwrap().unwrap().peer(), key(2));
    assert_eq!(helper.unwrap().unwrap().peer(), key(1));
    assert_eq!(invitation.state(now), State::Claimed(key(2)));
}

#[test]
fn an_altered_or_reflected_message_never_pairs() {
    let now = Instant::now();
    for number in 1..=6 {
        // The first and last byte, and one in every field between.
        for at in [0, 1, 17, 33, 47, 63, 64, 95] {
            let (mut invitation, typed) = invite(now);
            let mut altered = false;
            let (host, helper) = pair(&mut invitation, &typed, 2, now, &mut |n, message| {
                if n == number && at < message.len() {
                    message[at] ^= 1;
                    altered = true;
                }
            });
            if !altered {
                continue;
            }
            assert!(!matches!(helper, Some(Ok(_))), "message {number}, {at}");
            if number < 6 {
                assert!(!matches!(host, Some(Ok(_))), "message {number}, {at}");
                assert_eq!(invitation.state(now), State::Waiting);
            }
        }
    }
    // Each side gets back what it sent itself.
    for number in 2..=6 {
        let (mut invitation, typed) = invite(now);
        let mut sent: Vec<Vec<u8>> = Vec::new();
        let (host, helper) = pair(&mut invitation, &typed, 2, now, &mut |n, message| {
            sent.push(message.clone());
            if n == number {
                *message = match n {
                    // The helper's nonce and share, in message 2's shape.
                    2 => sent[0][17..].to_vec(),
                    // The host sent no tag yet, so its own message 2.
                    3 => sent[1].clone(),
                    // The helper's tag, with the host's real identity key.
                    4 => [&sent[2], &message[64..]].concat(),
                    // The host's own identity key, with the real signature.
                    5 => [&sent[3][64..], &message[32..]].concat(),
                    // The helper's own signature.
                    _ => sent[4][32..].to_vec(),
                };
            }
        });
        assert!(!matches!(helper, Some(Ok(_))), "message {number}");
        if number < 6 {
            assert!(!matches!(host, Some(Ok(_))), "message {number}");
            assert_eq!(invitation.state(now), State::Waiting);
        }
    }
}

#[test]
fn a_valid_claim_binds_exactly_one_helper() {
    let now = Instant::now();
    let (mut invitation, typed) = invite(now);
    let (host, _) = pair(&mut invitation, &typed, 2, now, &mut untouched);
    assert!(host.unwrap().is_ok());
    for seed in [2, 3] {
        let (host, helper) = pair(&mut invitation, &typed, seed, now, &mut untouched);
        assert_eq!(
            host.unwrap().unwrap_err(),
            PairingError::Begin(BeginError::AlreadyClaimed)
        );
        assert!(helper.is_none());
    }
    assert_eq!(invitation.state(now), State::Claimed(key(2)));
}

#[test]
fn an_expired_or_cancelled_invitation_refuses_a_claim() {
    let now = Instant::now();
    let refused = |reason| PairingError::Begin(BeginError::Ended(reason));

    let (mut expired, typed) = invite(now);
    let (host, _) = pair(&mut expired, &typed, 2, now + LIFETIME, &mut untouched);
    assert_eq!(host.unwrap().unwrap_err(), refused(EndReason::Expired));

    let (mut cancelled, typed) = invite(now);
    cancelled.cancel(now);
    let (host, _) = pair(&mut cancelled, &typed, 2, now, &mut untouched);
    assert_eq!(host.unwrap().unwrap_err(), refused(EndReason::Cancelled));

    // Also when it ends in the middle of a run that knows the code.
    let (mut invitation, typed) = invite(now);
    let begun = now + LIFETIME - Duration::from_secs(1);
    assert!(Duration::from_secs(1) < RUN_LIMIT);
    let (helper, message) = Helper::start(
        typed.parse().unwrap(),
        invitation.id(),
        FROM_HELPER,
        key(2),
        begun,
    )
    .unwrap();
    let (host, message) = Host::start(&mut invitation, FROM_HOST, &message, begun).unwrap();
    let (_helper, message) = helper.receive(&message, begun).unwrap();
    assert_eq!(
        host.receive(&mut invitation, &message, now + LIFETIME)
            .unwrap_err(),
        PairingError::Claim(ClaimError::Ended(EndReason::Expired))
    );
}

#[test]
fn repeated_wrong_codes_end_the_invitation() {
    let now = Instant::now();
    let (mut invitation, typed) = invite(now);
    for attempt in 0..MAX_ATTEMPTS {
        assert_eq!(invitation.state(now), State::Waiting, "attempt {attempt}");
        let (host, helper) = pair(&mut invitation, &wrong(&typed), 2, now, &mut untouched);
        assert_eq!(host.unwrap().unwrap_err(), PairingError::WrongCode);
        assert!(helper.is_none());
    }
    let ended = EndReason::TooManyWrongCodes;
    assert_eq!(invitation.state(now), State::Ended(ended));
    let (host, _) = pair(&mut invitation, &typed, 2, now, &mut untouched);
    assert_eq!(
        host.unwrap().unwrap_err(),
        PairingError::Begin(BeginError::Ended(ended))
    );
}

fn unhex(text: &str) -> Vec<u8> {
    assert_eq!(text.len() % 2, 0);
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

/// Yields one little-endian scalar and then zero bytes. pakery reduces 64
/// random bytes to a scalar, so it gets exactly this one.
struct ScalarRng(std::vec::IntoIter<u8>);

impl ScalarRng {
    fn new(scalar: &str) -> Self {
        Self(unhex(scalar).into_iter())
    }
}

impl TryRng for ScalarRng {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        unreachable!("pakery fills bytes")
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        unreachable!("pakery fills bytes")
    }

    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), Infallible> {
        bytes.fill_with(|| self.0.next().unwrap_or(0));
        Ok(())
    }
}

impl TryCryptoRng for ScalarRng {}

/// draft-irtf-cfrg-cpace-21, B.3: ristretto255 with SHA-512, in
/// initiator/responder mode.
#[test]
fn the_cpace_draft_ristretto255_vectors_hold() {
    const MODE: CpaceMode = CpaceMode::InitiatorResponder;
    let prs = b"Password";
    let ci = unhex("0b415f696e69746961746f720b425f726573706f6e646572");
    let sid = unhex("7e4b4791d6a8ef019b936c79fb7f2c57");
    let a_scalar = "da3d23700a9e5699258aef94dc060dfda5ebb61f02a5ea77fad53f4ff0976d08";
    let b_scalar = "d2316b454718c35362d83d69df6320f38578ed5984651435e2949762d900b80d";
    let a_share = unhex("d6bac480f2c386c394efc7c47adb9925dcd2630b64f240c50f8d0eec482b9157");
    let b_share = unhex("3ea7e0b19560d7c0b0f5734f63b955286dfa8232b5ebe63324e2d9e7433f7258");
    let isk = unhex(
        "b69effbf61b51d56401c0f65601abe428de8206feaaf0e32198896dcae7b35cd\
         2b38950a39dfd5d4a79164614c2984f7daa460b588c1e80c3fa2068af7900447",
    );
    let session_id = unhex(
        "bb1c449b35f0ea79a65c209f329a693d475e0ce2387bed9fe4b78f60b2a27c21\
         9813fb2cfe175ef40d2222d9261e66da7d78f7c55a303b1b8611dcdfab880c47",
    );
    let initiate = || {
        let mut rng = ScalarRng::new(a_scalar);
        CpaceInitiator::<CpaceRistretto255>::start(prs, &ci, &sid, b"ADa", &mut rng).unwrap()
    };
    let respond = |share: &[u8]| {
        let mut rng = ScalarRng::new(b_scalar);
        CpaceResponder::<CpaceRistretto255>::respond(
            share, prs, &ci, &sid, b"ADa", b"ADb", MODE, &mut rng,
        )
    };

    let (sent_a, initiator) = initiate();
    assert_eq!(sent_a, a_share);
    let (sent_b, b) = respond(&sent_a).unwrap();
    assert_eq!(sent_b, b_share);
    let a = initiator.finish(&sent_b, b"ADb", MODE).unwrap();
    for output in [a, b] {
        assert_eq!(output.isk.as_bytes(), isk);
        assert_eq!(output.session_id, session_id);
    }

    // B.3.11: a point that does not decode, and the identity.
    let invalid = unhex("2b3c6b8c4f3800e7aef6864025b4ed79bd599117e427c41bd47d93d654b4a51c");
    assert!(matches!(
        initiate().1.finish(&invalid, b"ADb", MODE),
        Err(CpaceError::InvalidPoint)
    ));
    assert!(matches!(respond(&invalid), Err(CpaceError::InvalidPoint)));
    let identity = [0; 32];
    assert!(matches!(
        initiate().1.finish(&identity, b"ADb", MODE),
        Err(CpaceError::IdentityPoint)
    ));
    assert!(matches!(respond(&identity), Err(CpaceError::IdentityPoint)));
}
