//! One-time invitations for attended remote help, and the handshake that
//! pairs two machines with one (#1825, ADR 0022, ADR 0023).
//!
//! The person who wants help (the host) creates an [`Invitation`] and tells
//! the helper its [`InvitationCode`]. The two sides then exchange the six
//! messages of [`Host`] and [`Helper`]. Together they prove, without revealing
//! the code, that both know it, and which p2panda identity key each side
//! holds. The first helper to finish claims the invitation and consumes the
//! code.
//!
//! This is only a state machine over byte messages. The crate opens no
//! connection and holds no private identity key. It is installed only as part
//! of `tuna-assisted`.
//!
//! # What a pairing does not prove
//!
//! **Consent.** A claimed invitation says who may ask, not what they may see or
//! do. Consent to share the screen or accept input stays with the desktop
//! portal, so there is deliberately no "may view" or "may control" state.
//!
//! # For the networked slice
//!
//! - The code is short enough to be found by trying every value offline. Never
//!   publish the code, or a topic, hash or other value derived from it that a
//!   guess can be checked against (ADR 0022, decision 6).
//! - The connection must already have proved both endpoint keys that
//!   [`Endpoints`] names, and must not carry message 1 as early data (ADR 0023,
//!   requirement 12).
//! - The CPace crates are not independently audited. They are accepted for use
//!   on a LAN only; internet use needs a new decision.

mod code;
mod invitation;
mod pairing;

pub use code::{InvalidCode, InvitationCode, RandomSourceError};
pub use invitation::{
    BeginError, ClaimError, EndReason, Invitation, State, LIFETIME, MAX_ATTEMPTS,
    MAX_CONCURRENT_ATTEMPTS,
};
pub use pairing::{
    Endpoints, Helper, HelperAwaitingClaim, HelperAwaitingHost, HelperSigning, Host,
    HostAwaitingIdentity, HostSigning, Paired, PairingError, Role, SigningRequest, MAX_MESSAGE_LEN,
    RUN_LIMIT,
};
