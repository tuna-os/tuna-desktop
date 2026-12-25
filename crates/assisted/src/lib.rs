//! The pairing handshake of attended remote help on the LAN: its transport,
//! discovery and host-side service. ADR 0023, delivery steps 3a, 3b-i and
//! 3b-ii-a (#1825).
//!
//! The person who wants help runs a [`PairingHost`] for one invitation, and may
//! [announce it on the LAN](PairingHost::announce_on_lan). The helper looks
//! with a [`LanBrowser`], chooses a host from its list and calls [`pair`]. Both
//! run [`tuna_assist`]'s state machines over one QUIC stream on a direct
//! connection, with no relay or port mapper. The only address lookup is mDNS,
//! on the host; the helper's endpoint has none.
//!
//! Nothing installs or starts any of it, and it holds no identity key: the
//! caller gives an [`IdentitySigner`]. The `tuna-assisted` binary [serves]
//! the host side as `org.tunaos.Assist1` and signs through
//! `tuna-identityd`. The helper side of the service (browse, choose, pair) is
//! step 3b-ii-b.
//!
//! [serves]: serve
//!
//! # What this does not show
//!
//! - A pairing is not consent to share the screen or accept input.
//! - Its tests use no multicast, so they do not show what a host announces on
//!   a network, or that a helper only sends queries (step 3c).
//! - The endpoint is configured to contact no relay and no outside service,
//!   but only a packet capture on an isolated network can prove that (step 3c).
//! - iroh's NAT traversal cannot be switched off. A peer on a connection can
//!   give it further addresses to probe, which [`local_addresses`] never sees.
//!   This comes from reading iroh 1.7.0 and is not tested.

mod discovery;
mod helper;
mod host;
mod interfaces;
mod mdns;
mod service;
mod signer;
mod wire;

pub use discovery::{
    label, local_addresses, FoundHost, HostList, Subnet, MAX_ADDRESSES, MAX_HOSTS,
};
pub use helper::pair;
pub use host::{HostError, HostEvent, PairingHost, MAX_UNSTARTED};
pub use mdns::{LanBrowser, SERVICE_NAME};
pub use service::{serve, ServeError, BUS_NAME, INTERFACE, OBJECT_PATH};
pub use signer::{IdentitySigner, SignError};
pub use wire::{RunError, PAIRING_ALPN};
