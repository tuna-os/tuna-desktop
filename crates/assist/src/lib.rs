//! One-time invitations for attended remote help (#1825, ADR 0022).
//!
//! The person who wants help (the host) creates an [`Invitation`] and tells
//! the helper its [`InvitationCode`]. The first claim with the right code
//! binds the invitation to that helper's key and consumes the code.
//!
//! This is only the invitation's life cycle. The crate opens no connection,
//! and nothing installs or starts it.
//!
//! # What a claim does not prove
//!
//! - **The helper's key.** [`Invitation::claim`] believes the key it is given.
//!   The caller must already have authenticated it: the peer must have proven
//!   that it holds the matching signing key. No transport does so yet.
//! - **Consent.** A claimed invitation says who may ask, not what they may see
//!   or do. Consent to share the screen or accept input stays with the desktop
//!   portal, so there is deliberately no "may view" or "may control" state.
//!
//! # For the networked slice
//!
//! The code is short enough to be found by trying every value offline. Never
//! publish the code, or a topic, hash or other value derived from it that a
//! guess can be checked against (ADR 0022, decision 6).

mod code;
mod invitation;

pub use code::{InvalidCode, InvitationCode, RandomSourceError};
pub use invitation::{ClaimError, EndReason, Invitation, State, LIFETIME, MAX_WRONG_CODES};
