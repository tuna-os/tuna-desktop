//! LAN transport for the pairing handshake of attended remote help: ADR 0023,
//! delivery step 3a (#1825).
//!
//! The person who wants help runs a [`PairingHost`] for one invitation. The
//! helper chooses it from a [`HostList`] and calls [`pair`]. Both run
//! [`tuna_assist`]'s state machines over one QUIC stream on a direct
//! connection, with no relay, port mapper or address lookup.
//!
//! This is a library only. Nothing installs or starts it, it discovers no
//! host (mDNS is step 3b), and it holds no identity key: the caller gives an
//! [`IdentitySigner`].
//!
//! # What this does not show
//!
//! - A pairing is not consent to share the screen or accept input.
//! - The endpoint is configured to contact no relay and no outside service,
//!   but only a packet capture on an isolated network can prove that (step 3c).
//! - iroh's NAT traversal cannot be switched off. A peer on a connection can
//!   give it further addresses to probe, which [`local_addresses`] never sees.
//!   This comes from reading iroh 1.7.0 and is not tested.

mod discovery;
mod helper;
mod host;
mod signer;
mod wire;

pub use discovery::{
    label, local_addresses, FoundHost, HostList, Subnet, MAX_ADDRESSES, MAX_HOSTS,
};
pub use helper::pair;
pub use host::{HostError, HostEvent, PairingHost, MAX_UNSTARTED};
pub use signer::{IdentitySigner, SignError};
pub use wire::{RunError, PAIRING_ALPN};
