//! The pairing handshake of attended remote help on the LAN: its transport,
//! discovery and service (ADR 0023, delivery steps 3a and 3b), and the session
//! a pairing leads to (ADR 0028, steps 1 to 3, 4a, 4b-i and 4b-ii; #1825).
//!
//! The person who wants help runs a [`PairingHost`] for one invitation, and may
//! [announce it on the LAN](PairingHost::announce_on_lan). The helper looks
//! with a [`LanBrowser`], chooses a host from its list and calls [`pair`]. Both
//! run [`tuna_assist`]'s state machines over one QUIC stream on a direct
//! connection, with no relay or port mapper. The only address lookup is mDNS,
//! on the host; the helper's endpoint has none.
//!
//! [`PairingHost::run_session`] and [`pair_session`] keep the connection open
//! as a [`Session`] (ADR 0028, step 1). The service holds one for each pairing
//! it makes (step 2): the host's person may allow, refuse or end it. After an
//! allow, the ScreenCast portal is asked for the screen, and the grant is
//! withdrawn when the session ends (step 3). A host's [`Session`] can carry
//! frames to the helper's (step 4a), and an [`Encoder`] turns a video source
//! into such frames (step 4b-i). Once the portal has granted the screen, the
//! service gives the encoder that stream as its source and sends the frames
//! (step 4b-ii). There is no viewer: the helper's service hands them to its
//! caller on a pipe (step 6a), or discards them.
//!
//! This library holds no identity key: the
//! caller gives an [`IdentitySigner`]. The `tuna-assisted` binary [serves]
//! both sides as `org.tunaos.Assist1` (the helper browses, chooses and pairs)
//! and signs through `tuna-identityd`. The packages install that binary, and
//! only D-Bus activation starts it.
//!
//! [serves]: serve
//!
//! # What this does not show
//!
//! - A pairing is not consent to share the screen or accept input.
//! - The session's path check does not see a helper that moves an open path to
//!   another address (ADR 0028, "Threats").
//! - Its cargo tests use no multicast and contact nothing but loopback. What a
//!   host and a helper send on a network is shown by
//!   `scripts/tuna-assist-net-proof` (step 3c-i), for one pairing over IPv4.
//! - iroh's NAT traversal cannot be switched off. A peer on a connection can
//!   give it further addresses to probe, which [`local_addresses`] never sees.
//!   The same script shows that, over IPv4, `tuna-assisted` probes only those
//!   on a subnet it listens on. [`pair`] and [`PairingHost::bind`] given no
//!   address listen with a default route, and probe any of them.

mod discovery;
mod eis;
mod encoder;
mod frames;
mod helper;
mod host;
mod input;
mod interfaces;
mod internet;
#[cfg(test)] // Step 4 calls it; until then only tests do.
mod internet_path;
mod mdns;
mod portal;
mod service;
mod session;
mod signer;
mod wire;

pub use discovery::{
    label, local_addresses, FoundHost, HostList, Subnet, MAX_ADDRESSES, MAX_HOSTS,
};
pub use encoder::{EncodeError, Encoder, MAX_SOURCE_HEIGHT, MAX_SOURCE_WIDTH};
pub use frames::{FrameReceiver, FrameSender, FrameSlot, MAX_FRAME_LEN};
pub use helper::{pair, pair_session};
pub use host::{HostError, HostEvent, PairingHost, MAX_UNSTARTED};
pub use input::{
    button_allowed, key_allowed, InputMessage, InputSender, InputSink, MAX_HELD_KEYS,
    MAX_INPUT_LEN, MAX_INPUT_PER_SECOND, OVERRUN_LIMIT,
};
pub use internet::{
    InternetInvitation, InvalidInvitation, InvalidRelay, Relay, RelaySetting, INVITATION_TEXT_LEN,
};
pub use mdns::{LanBrowser, SERVICE_NAME};
pub use service::{serve, ServeError, BUS_NAME, INTERFACE, OBJECT_PATH};
pub use session::{Cause, Notice, Session, SessionEnd, SessionEvent, Timing, SESSION_ALPN};
pub use signer::{IdentitySigner, SignError};
pub use wire::{RunError, PAIRING_ALPN};
