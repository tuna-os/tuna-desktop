//! The pairing handshake of ADR 0023, without a transport.
//!
//! | # | From | Content |
//! |---|---|---|
//! | 1 | Helper | Version (1 byte), invitation identifier (16), nonce (16), CPace share (32) |
//! | 2 | Host | Nonce (16), CPace share (32) |
//! | 3 | Helper | Key confirmation tag (64) |
//! | 4 | Host | Key confirmation tag (64), host identity key (32) |
//! | 5 | Helper | Helper identity key (32), signature (64) |
//! | 6 | Host | Signature (64) |
//!
//! Every step consumes its state, so none can be repeated or skipped. After
//! an error the run is over.

use std::convert::Infallible;
use std::fmt;
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use p2panda_core::{Signature, VerifyingKey};
use pakery_core::encoding::lv_cat;
use pakery_core::SharedSecret;
use pakery_cpace::{CpaceInitiator, CpaceMode, CpaceResponder, InitiatorState};
use pakery_crypto::suites::CpaceRistretto255;
use rand::rngs::SysRng;
use rand::{TryCryptoRng, TryRng};
use sha2::{Digest, Sha512};
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

use crate::code::{InvitationCode, RandomSourceError};
use crate::invitation::{Attempt, BeginError, ClaimError, Invitation};

/// A longer message is refused before anything in it is read. A transport
/// must apply the same limit before it allocates memory for a message.
pub const MAX_MESSAGE_LEN: usize = 1024;
/// A run is refused once this much time has passed since it began.
pub const RUN_LIMIT: Duration = Duration::from_secs(10);

const PROTOCOL: &str = "org.tunaos.assist.pairing.v1";
const VERSION: u8 = 1;
/// What a peer gets instead of the next message, whatever went wrong. No
/// other message has this length, and no version is 0.
const REFUSAL: [u8; 1] = [0];

type Tag = Zeroizing<Vec<u8>>;

/// The transport keys of the connection that carries the messages, as this
/// side sees them. The transport must already have proved the peer's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoints {
    pub own: [u8; 32],
    pub peer: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Host,
    Helper,
}

impl Role {
    /// The name in keyed and signed messages.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Helper => "helper",
        }
    }
}

/// Why a run ended, for this side's own user only. The peer gets
/// [`refusal`](Self::refusal), which says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingError {
    RandomSource(RandomSourceError),
    /// Longer than [`MAX_MESSAGE_LEN`].
    TooLong,
    /// The wrong length, or a field that cannot be decoded.
    Malformed,
    UnknownVersion,
    /// Message 1 names another invitation.
    OtherInvitation,
    /// The peer sent back this side's own share, endpoint key or identity key.
    Reflected,
    Begin(BeginError),
    Claim(ClaimError),
    /// The peer's CPace share is not a usable group element.
    BadShare,
    /// Key confirmation failed: the codes differ, or a message was altered.
    WrongCode,
    /// The peer did not prove that it holds its identity key.
    BadSignature,
    /// The signature given for this side is not by its own identity key, or
    /// does not cover the requested fields.
    BadOwnSignature,
    /// [`RUN_LIMIT`] has passed.
    TimedOut,
    /// The peer ended the run and did not say why.
    Refused,
}

impl PairingError {
    /// What to send to the peer: the same bytes for every error. After
    /// [`Refused`](Self::Refused) there is nobody left to tell.
    pub fn refusal(&self) -> &'static [u8] {
        &REFUSAL
    }
}

impl fmt::Display for PairingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::RandomSource(error) => return error.fmt(f),
            Self::Begin(error) => return error.fmt(f),
            Self::Claim(error) => return error.fmt(f),
            Self::TooLong => "the message is too long",
            Self::Malformed => "the message is malformed",
            Self::UnknownVersion => "the other side uses an unknown pairing version",
            Self::OtherInvitation => "the message is for another invitation",
            Self::Reflected => "the other side sent back our own key",
            Self::BadShare => "the other side's key share is invalid",
            Self::WrongCode => "wrong invitation code",
            Self::BadSignature => "the other side did not prove its identity key",
            Self::BadOwnSignature => "our own signature does not match our identity key",
            Self::TimedOut => "the pairing took too long",
            Self::Refused => "the other side refused the pairing",
        })
    }
}

impl std::error::Error for PairingError {}

impl From<RandomSourceError> for PairingError {
    fn from(error: RandomSourceError) -> Self {
        Self::RandomSource(error)
    }
}

impl From<BeginError> for PairingError {
    fn from(error: BeginError) -> Self {
        Self::Begin(error)
    }
}

impl From<ClaimError> for PairingError {
    fn from(error: ClaimError) -> Self {
        Self::Claim(error)
    }
}

/// What one side must sign with its p2panda identity key. The crate never
/// holds that key.
///
/// `peer_identity` is only a field to sign. It is **not** an authenticated
/// peer: only [`Paired`] names one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigningRequest {
    /// The signer's role.
    pub role: Role,
    pub invitation: [u8; 16],
    pub host_endpoint: [u8; 32],
    pub helper_endpoint: [u8; 32],
    /// SHA-512 over the version, the session identifier, the host's nonce and
    /// both CPace shares.
    pub handshake_hash: [u8; 64],
    pub peer_identity: VerifyingKey,
}

impl SigningRequest {
    /// The exact bytes to sign, for a signer whose public key is `signer`:
    /// the protocol name and a newline, then, each with its length before it,
    /// the role, the invitation identifier, the host's and the helper's
    /// endpoint key, the handshake hash, and the host's and the helper's
    /// identity key.
    pub fn signed_bytes(&self, signer: &VerifyingKey) -> Vec<u8> {
        let (host, helper) = match self.role {
            Role::Host => (signer, &self.peer_identity),
            Role::Helper => (&self.peer_identity, signer),
        };
        let mut bytes = format!("{PROTOCOL}\n").into_bytes();
        bytes.extend(lv_cat(&[
            self.role.as_str().as_bytes(),
            &self.invitation,
            &self.host_endpoint,
            &self.helper_endpoint,
            &self.handshake_hash,
            host.as_bytes(),
            helper.as_bytes(),
        ]));
        bytes
    }

    /// `VerifyingKey::verify` is strict: it refuses weak keys.
    fn is_signed(&self, signer: &VerifyingKey, signature: &Signature) -> bool {
        signer.verify(&self.signed_bytes(signer), signature)
    }
}

/// A completed pairing. It is not consent to share anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paired {
    peer: VerifyingKey,
}

impl Paired {
    /// The identity key the other side proved to hold.
    pub fn peer(&self) -> VerifyingKey {
        self.peer
    }
}

/// The public facts of one run, known to both sides from message 1 on.
struct Run {
    began: Instant,
    invitation: [u8; 16],
    host_endpoint: [u8; 32],
    helper_endpoint: [u8; 32],
    helper_nonce: [u8; 16],
}

impl Run {
    fn check_time(&self, now: Instant) -> Result<(), PairingError> {
        if now.saturating_duration_since(self.began) >= RUN_LIMIT {
            return Err(PairingError::TimedOut);
        }
        Ok(())
    }

    /// CPace's channel identifier.
    fn channel(&self) -> Vec<u8> {
        lv_cat(&[
            PROTOCOL.as_bytes(),
            &[VERSION],
            &self.host_endpoint,
            &self.helper_endpoint,
        ])
    }

    /// CPace's session identifier, new for every run.
    fn sid(&self) -> Vec<u8> {
        [self.invitation, self.helper_nonce].concat()
    }

    fn request(
        &self,
        role: Role,
        handshake_hash: [u8; 64],
        peer_identity: VerifyingKey,
    ) -> SigningRequest {
        SigningRequest {
            role,
            invitation: self.invitation,
            host_endpoint: self.host_endpoint,
            helper_endpoint: self.helper_endpoint,
            handshake_hash,
            peer_identity,
        }
    }
}

fn handshake_hash(
    sid: &[u8],
    host_nonce: &[u8; 16],
    helper_share: &[u8],
    host_share: &[u8],
) -> [u8; 64] {
    Sha512::digest(lv_cat(&[
        &[VERSION],
        sid,
        host_nonce,
        helper_share,
        host_share,
    ]))
    .into()
}

fn hmac_sha512(key: &[u8], message: &[u8]) -> Tag {
    let mut mac = Hmac::<Sha512>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(message);
    let mut output = mac.finalize().into_bytes();
    let tag = Zeroizing::new(output.to_vec());
    output.as_mut_slice().zeroize();
    tag
}

/// The key confirmation tag that `role` sends.
fn confirmation_tag(
    isk: &SharedSecret,
    role: Role,
    sid: &[u8],
    helper_share: &[u8],
    host_share: &[u8],
    host_nonce: &[u8; 16],
) -> Tag {
    let key = hmac_sha512(
        isk.as_bytes(),
        &lv_cat(&[PROTOCOL.as_bytes(), role.as_str().as_bytes(), sid]),
    );
    // The host's associated data is its nonce. The helper's is empty.
    hmac_sha512(&key, &lv_cat(&[helper_share, b"", host_share, host_nonce]))
}

fn check_tag(expected: &Tag, received: &[u8; 64]) -> Result<(), PairingError> {
    if bool::from(expected.as_slice().ct_eq(received)) {
        Ok(())
    } else {
        Err(PairingError::WrongCode)
    }
}

/// The random input of one run, drawn before CPace so that a failure of the
/// system's source is an error: pakery's own interface cannot report one.
struct Entropy {
    nonce: [u8; 16],
    scalar: Zeroizing<Vec<u8>>,
}

impl Entropy {
    fn draw(source: &mut impl TryCryptoRng) -> Result<Self, RandomSourceError> {
        let mut entropy = Self {
            nonce: [0; 16],
            scalar: Zeroizing::new(vec![0; 64]),
        };
        source
            .try_fill_bytes(&mut entropy.nonce)
            .and_then(|()| source.try_fill_bytes(&mut entropy.scalar))
            .map_err(|_| RandomSourceError)?;
        Ok(entropy)
    }
}

/// Hands drawn bytes to pakery once. If pakery asked for any other amount,
/// [`check`](Self::check) fails and the result must not be used.
struct Drawn<'a> {
    left: &'a [u8],
    overrun: bool,
}

impl<'a> Drawn<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            left: bytes,
            overrun: false,
        }
    }

    fn check(&self) -> Result<(), RandomSourceError> {
        if self.overrun || !self.left.is_empty() {
            return Err(RandomSourceError);
        }
        Ok(())
    }
}

impl TryRng for Drawn<'_> {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        self.overrun = true;
        Ok(0)
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        self.overrun = true;
        Ok(0)
    }

    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), Infallible> {
        if let Some((drawn, left)) = self.left.split_at_checked(bytes.len()) {
            bytes.copy_from_slice(drawn);
            self.left = left;
        } else {
            self.overrun = true;
        }
        Ok(())
    }
}

impl TryCryptoRng for Drawn<'_> {}

/// Reads the fixed-size fields of a message.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    /// Any message but the first, which must have exactly `len` bytes.
    fn of(message: &'a [u8], len: usize) -> Result<Self, PairingError> {
        if message.len() > MAX_MESSAGE_LEN {
            return Err(PairingError::TooLong);
        }
        if message == REFUSAL {
            return Err(PairingError::Refused);
        }
        if message.len() != len {
            return Err(PairingError::Malformed);
        }
        Ok(Self(message))
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], PairingError> {
        let (field, rest) = self.0.split_first_chunk().ok_or(PairingError::Malformed)?;
        self.0 = rest;
        Ok(*field)
    }

    fn identity(&mut self) -> Result<VerifyingKey, PairingError> {
        VerifyingKey::from_bytes(&self.take()?).map_err(|_| PairingError::Malformed)
    }

    fn signature(&mut self) -> Result<Signature, PairingError> {
        Ok(Signature::from_bytes(&self.take()?))
    }
}

/// Debug output with the type's name only: the states hold secrets.
macro_rules! opaque_debug {
    ($($state:ident)*) => {$(
        impl fmt::Debug for $state {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($state)).finish_non_exhaustive()
            }
        }
    )*};
}

opaque_debug!(Helper HelperAwaitingHost HelperSigning HelperAwaitingClaim);
opaque_debug!(Host HostAwaitingIdentity HostSigning);

/// The helper's side, waiting for message 2.
pub struct Helper {
    run: Run,
    identity: VerifyingKey,
    share: Vec<u8>,
    cpace: InitiatorState<CpaceRistretto255>,
}

impl Helper {
    /// Starts one run against the invitation the person chose, and returns
    /// message 1.
    ///
    /// It takes the typed code by value: one code is for one run. Never retry
    /// on your own, and never try a code against several invitations. That
    /// would spend other hosts' attempts and give each false host a guess.
    pub fn start(
        code: InvitationCode,
        invitation: [u8; 16],
        endpoints: Endpoints,
        identity: VerifyingKey,
        now: Instant,
    ) -> Result<(Self, Vec<u8>), PairingError> {
        let entropy = Entropy::draw(&mut SysRng)?;
        Self::start_with(entropy, code, invitation, endpoints, identity, now)
    }

    fn start_with(
        entropy: Entropy,
        code: InvitationCode,
        invitation: [u8; 16],
        endpoints: Endpoints,
        identity: VerifyingKey,
        now: Instant,
    ) -> Result<(Self, Vec<u8>), PairingError> {
        if endpoints.own == endpoints.peer {
            return Err(PairingError::Reflected);
        }
        let run = Run {
            began: now,
            invitation,
            host_endpoint: endpoints.peer,
            helper_endpoint: endpoints.own,
            helper_nonce: entropy.nonce,
        };
        let mut rng = Drawn::new(&entropy.scalar);
        let (share, cpace) =
            CpaceInitiator::start(code.password(), &run.channel(), &run.sid(), b"", &mut rng)
                .map_err(|_| PairingError::BadShare)?;
        rng.check()?;
        let message = [
            &[VERSION],
            run.invitation.as_slice(),
            &run.helper_nonce,
            &share,
        ]
        .concat();
        let helper = Self {
            run,
            identity,
            share,
            cpace,
        };
        Ok((helper, message))
    }

    /// Reads message 2 and returns message 3.
    pub fn receive(
        self,
        message: &[u8],
        now: Instant,
    ) -> Result<(HelperAwaitingHost, Vec<u8>), PairingError> {
        self.run.check_time(now)?;
        let mut fields = Fields::of(message, 16 + 32)?;
        let host_nonce: [u8; 16] = fields.take()?;
        let host_share: [u8; 32] = fields.take()?;
        if host_share.as_slice() == self.share {
            return Err(PairingError::Reflected);
        }
        let output = self
            .cpace
            .finish(&host_share, &host_nonce, CpaceMode::InitiatorResponder)
            .map_err(|_| PairingError::BadShare)?;
        let sid = self.run.sid();
        let tag = |role| {
            confirmation_tag(
                &output.isk,
                role,
                &sid,
                &self.share,
                &host_share,
                &host_nonce,
            )
        };
        let message = tag(Role::Helper).to_vec();
        let next = HelperAwaitingHost {
            host_tag: tag(Role::Host),
            handshake_hash: handshake_hash(&sid, &host_nonce, &self.share, &host_share),
            run: self.run,
            identity: self.identity,
        };
        Ok((next, message))
    }
}

/// The helper's side, waiting for message 4.
pub struct HelperAwaitingHost {
    run: Run,
    identity: VerifyingKey,
    host_tag: Tag,
    handshake_hash: [u8; 64],
}

impl HelperAwaitingHost {
    /// Reads message 4. The host knows the code if this succeeds, but has not
    /// proved its identity key yet.
    pub fn receive(self, message: &[u8], now: Instant) -> Result<HelperSigning, PairingError> {
        self.run.check_time(now)?;
        let mut fields = Fields::of(message, 64 + 32)?;
        check_tag(&self.host_tag, &fields.take()?)?;
        let host = fields.identity()?;
        if host == self.identity {
            return Err(PairingError::Reflected);
        }
        Ok(HelperSigning {
            request: self.run.request(Role::Helper, self.handshake_hash, host),
            run: self.run,
            identity: self.identity,
        })
    }
}

/// The helper's side, waiting for its own identity signature.
pub struct HelperSigning {
    run: Run,
    identity: VerifyingKey,
    request: SigningRequest,
}

impl HelperSigning {
    /// What to sign. The host's identity key in it is not authenticated yet:
    /// do not show it.
    pub fn request(&self) -> &SigningRequest {
        &self.request
    }

    /// Takes the signature over [`request`](Self::request) and returns
    /// message 5.
    pub fn sign(
        self,
        signature: &Signature,
        now: Instant,
    ) -> Result<(HelperAwaitingClaim, Vec<u8>), PairingError> {
        self.run.check_time(now)?;
        if !self.request.is_signed(&self.identity, signature) {
            return Err(PairingError::BadOwnSignature);
        }
        let message = [self.identity.as_bytes().as_slice(), &signature.to_bytes()].concat();
        let next = HelperAwaitingClaim {
            host: self.request.peer_identity,
            expected: self
                .run
                .request(Role::Host, self.request.handshake_hash, self.identity),
            run: self.run,
        };
        Ok((next, message))
    }
}

/// The helper's side, waiting for message 6.
pub struct HelperAwaitingClaim {
    run: Run,
    host: VerifyingKey,
    /// What the host must have signed.
    expected: SigningRequest,
}

impl HelperAwaitingClaim {
    /// Reads message 6. The host is authenticated, and has recorded the claim,
    /// only if this succeeds.
    pub fn receive(self, message: &[u8], now: Instant) -> Result<Paired, PairingError> {
        self.run.check_time(now)?;
        let signature = Fields::of(message, 64)?.signature()?;
        if !self.expected.is_signed(&self.host, &signature) {
            return Err(PairingError::BadSignature);
        }
        Ok(Paired { peer: self.host })
    }
}

/// The host's side, waiting for message 3.
///
/// Every step takes the invitation the run began with, and refuses to go on
/// when it has expired, been cancelled or been claimed by another run.
/// Dropping a run, at any step, counts as a wrong code.
pub struct Host {
    run: Run,
    attempt: Attempt,
    helper_tag: Tag,
    host_tag: Tag,
    handshake_hash: [u8; 64],
}

impl Host {
    /// Reads message 1 and returns message 2.
    ///
    /// A malformed message, or one for another invitation, costs nothing. All
    /// that follows spends one of the invitation's attempts for good.
    pub fn start(
        invitation: &mut Invitation,
        endpoints: Endpoints,
        message: &[u8],
        now: Instant,
    ) -> Result<(Self, Vec<u8>), PairingError> {
        let entropy = Entropy::draw(&mut SysRng)?;
        Self::start_with(entropy, invitation, endpoints, message, now)
    }

    fn start_with(
        entropy: Entropy,
        invitation: &mut Invitation,
        endpoints: Endpoints,
        message: &[u8],
        now: Instant,
    ) -> Result<(Self, Vec<u8>), PairingError> {
        if endpoints.own == endpoints.peer {
            return Err(PairingError::Reflected);
        }
        if message.len() > MAX_MESSAGE_LEN {
            return Err(PairingError::TooLong);
        }
        // Before the length, which another version may change.
        if message.first().is_some_and(|&version| version != VERSION) {
            return Err(PairingError::UnknownVersion);
        }
        let mut fields = Fields::of(message, 1 + 16 + 16 + 32)?;
        let [_version] = fields.take()?;
        if fields.take()? != invitation.id() {
            return Err(PairingError::OtherInvitation);
        }
        let run = Run {
            began: now,
            invitation: invitation.id(),
            host_endpoint: endpoints.own,
            helper_endpoint: endpoints.peer,
            helper_nonce: fields.take()?,
        };
        let helper_share: [u8; 32] = fields.take()?;

        let attempt = invitation.begin(run.helper_nonce, now)?;
        let host_nonce = entropy.nonce;
        let sid = run.sid();
        let mut rng = Drawn::new(&entropy.scalar);
        let (host_share, output) = CpaceResponder::<CpaceRistretto255>::respond(
            &helper_share,
            invitation.code_for(&attempt, now)?.password(),
            &run.channel(),
            &sid,
            b"",
            &host_nonce,
            CpaceMode::InitiatorResponder,
            &mut rng,
        )
        .map_err(|_| PairingError::BadShare)?;
        rng.check()?;
        if host_share == helper_share {
            return Err(PairingError::Reflected);
        }
        let tag = |role| {
            confirmation_tag(
                &output.isk,
                role,
                &sid,
                &helper_share,
                &host_share,
                &host_nonce,
            )
        };
        let message = [host_nonce.as_slice(), &host_share].concat();
        let host = Self {
            helper_tag: tag(Role::Helper),
            host_tag: tag(Role::Host),
            handshake_hash: handshake_hash(&sid, &host_nonce, &helper_share, &host_share),
            run,
            attempt,
        };
        Ok((host, message))
    }

    /// Reads message 3 and returns message 4. The helper knows the code if
    /// this succeeds, but has not named itself yet.
    pub fn receive(
        self,
        invitation: &mut Invitation,
        message: &[u8],
        now: Instant,
    ) -> Result<(HostAwaitingIdentity, Vec<u8>), PairingError> {
        self.run.check_time(now)?;
        invitation.code_for(&self.attempt, now)?;
        check_tag(&self.helper_tag, &Fields::of(message, 64)?.take()?)?;
        let message = [
            self.host_tag.as_slice(),
            invitation.host().as_bytes().as_slice(),
        ]
        .concat();
        let next = HostAwaitingIdentity {
            run: self.run,
            attempt: self.attempt,
            handshake_hash: self.handshake_hash,
        };
        Ok((next, message))
    }
}

/// The host's side, waiting for message 5.
pub struct HostAwaitingIdentity {
    run: Run,
    attempt: Attempt,
    handshake_hash: [u8; 64],
}

impl HostAwaitingIdentity {
    /// Reads message 5 and checks the helper's identity signature.
    pub fn receive(
        self,
        invitation: &mut Invitation,
        message: &[u8],
        now: Instant,
    ) -> Result<HostSigning, PairingError> {
        self.run.check_time(now)?;
        invitation.code_for(&self.attempt, now)?;
        let mut fields = Fields::of(message, 32 + 64)?;
        let helper = fields.identity()?;
        if helper == invitation.host() {
            return Err(PairingError::Reflected);
        }
        let signature = fields.signature()?;
        let expected = self
            .run
            .request(Role::Helper, self.handshake_hash, invitation.host());
        if !expected.is_signed(&helper, &signature) {
            return Err(PairingError::BadSignature);
        }
        Ok(HostSigning {
            request: self.run.request(Role::Host, self.handshake_hash, helper),
            run: self.run,
            attempt: self.attempt,
        })
    }
}

/// The host's side, waiting for its own identity signature.
pub struct HostSigning {
    run: Run,
    attempt: Attempt,
    request: SigningRequest,
}

impl HostSigning {
    /// What to sign. The helper's identity key in it has not claimed the
    /// invitation yet: do not show it.
    pub fn request(&self) -> &SigningRequest {
        &self.request
    }

    /// Takes the signature over [`request`](Self::request), claims the
    /// invitation for the helper, and only then returns message 6.
    pub fn sign(
        self,
        invitation: &mut Invitation,
        signature: &Signature,
        now: Instant,
    ) -> Result<(Paired, Vec<u8>), PairingError> {
        self.run.check_time(now)?;
        if !self.request.is_signed(&invitation.host(), signature) {
            return Err(PairingError::BadOwnSignature);
        }
        let peer = self.request.peer_identity;
        invitation.confirm(self.attempt, peer, now)?;
        Ok((Paired { peer }, signature.to_bytes().to_vec()))
    }
}

#[cfg(test)]
mod tests;
