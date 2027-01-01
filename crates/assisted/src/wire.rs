//! The endpoint both sides use, and messages on a QUIC stream: each is a
//! two-byte big-endian length, then that many bytes.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use iroh::endpoint::{
    presets, BindOpts, Builder, Connection, PortmapperConfig, QuicTransportConfig,
    QuicTransportConfigBuilder, RecvStream, SendStream, VarInt,
};
use iroh::{Endpoint, RelayMode};
use tokio::time::timeout;
use tuna_assist::{PairingError, MAX_MESSAGE_LEN};

use crate::discovery::Subnet;
use crate::frames::SEND_WINDOW;
use crate::signer::SignError;

/// Pairing's own ALPN.
pub const PAIRING_ALPN: &[u8] = b"org.tunaos.assist.pairing/1";

/// How long the last message is given to arrive before the connection closes.
pub(crate) const DELIVERY: Duration = Duration::from_secs(2);

/// Why a run did not pair. It is for this side's own user: the peer is told
/// only that the run was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    Pairing(PairingError),
    Signer(SignError),
    /// The endpoint could not be set up.
    Endpoint(String),
    /// The connection could not be made, or broke off.
    Connection(String),
    /// This side gave the run up: browsing was stopped.
    Stopped,
}

impl RunError {
    pub(crate) fn connection(error: impl fmt::Display) -> Self {
        Self::Connection(error.to_string())
    }
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pairing(error) => error.fmt(f),
            Self::Signer(SignError) => f.write_str("the pairing could not be signed"),
            Self::Endpoint(error) => write!(f, "the endpoint could not be set up: {error}"),
            Self::Connection(error) => write!(f, "the connection failed: {error}"),
            Self::Stopped => f.write_str("the run was stopped"),
        }
    }
}

impl std::error::Error for RunError {}

impl From<PairingError> for RunError {
    fn from(error: PairingError) -> Self {
        Self::Pairing(error)
    }
}

impl From<SignError> for RunError {
    fn from(error: SignError) -> Self {
        Self::Signer(error)
    }
}

/// A new endpoint with a new random key. `bind` limits it to one local
/// address; without it, it listens on every interface.
///
/// It starts from the `Minimal` preset, which only picks the cryptography.
/// Never use `N0`, or `N0DisableRelay`, which still publishes to and resolves
/// from Number 0's DNS service.
pub(crate) async fn endpoint(
    bind: Option<SocketAddr>,
    alpns: Vec<Vec<u8>>,
) -> Result<Endpoint, RunError> {
    let mut builder = builder(alpns);
    if let Some(address) = bind {
        builder = builder
            .clear_ip_transports()
            .bind_addr(address)
            .map_err(endpoint_error)?;
    }
    builder.bind().await.map_err(endpoint_error)
}

/// An endpoint like [`endpoint`]'s that listens on the address of each of
/// `subnets`, and on nothing else. It is an error if it can listen on none.
pub(crate) async fn endpoint_on(
    subnets: &[Subnet],
    alpns: Vec<Vec<u8>>,
) -> Result<Endpoint, RunError> {
    let mut builder = builder(alpns).clear_ip_transports();
    for subnet in subnets {
        // Not required: an address can be gone, or not yet usable, by now.
        let options = BindOpts::default()
            .set_prefix_len(subnet.prefix())
            .set_is_default_route(false)
            .set_is_required(false);
        builder = builder
            .bind_addr_with_opts(SocketAddr::new(subnet.address(), 0), options)
            .map_err(endpoint_error)?;
    }
    let endpoint = builder.bind().await.map_err(endpoint_error)?;
    if endpoint.bound_sockets().is_empty() {
        endpoint.close().await;
        return Err(endpoint_error("no local address could be listened on"));
    }
    Ok(endpoint)
}

fn endpoint_error(error: impl fmt::Display) -> RunError {
    RunError::Endpoint(error.to_string())
}

pub(crate) fn builder(alpns: Vec<Vec<u8>>) -> Builder {
    builder_with(alpns, transport())
}

/// [`builder`] with a transport that the caller has changed from
/// [`transport`].
pub(crate) fn builder_with(alpns: Vec<Vec<u8>>, transport: QuicTransportConfig) -> Builder {
    Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .portmapper_config(PortmapperConfig::Disabled)
        .clear_address_lookup()
        .transport_config(transport)
        .alpns(alpns)
}

pub(crate) fn transport_builder() -> QuicTransportConfigBuilder {
    // One stream, and no datagrams: all that pairing uses. A session's helper
    // later allows one unidirectional stream, for frames (ADR 0028, step 4a),
    // and its host raises its limit by one at each `control-granted`, for the
    // helper's input (ADR 0030, step 1). The send window keeps what a host
    // queues for the helper small.
    QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(VarInt::from_u32(1))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .datagram_receive_buffer_size(None)
        .send_window(SEND_WINDOW)
}

fn transport() -> QuicTransportConfig {
    transport_builder().build()
}

pub(crate) async fn write(send: &mut SendStream, message: &[u8]) -> Result<(), RunError> {
    let length = u16::try_from(message.len()).map_err(|_| PairingError::TooLong)?;
    let frame = [&length.to_be_bytes(), message].concat();
    send.write_all(&frame).await.map_err(RunError::connection)
}

/// Reads one message. An over-long one is refused from its length alone,
/// before anything is allocated for it.
pub(crate) async fn read(recv: &mut RecvStream) -> Result<Vec<u8>, RunError> {
    let mut length = [0; 2];
    recv.read_exact(&mut length)
        .await
        .map_err(RunError::connection)?;
    let length = usize::from(u16::from_be_bytes(length));
    if length > MAX_MESSAGE_LEN {
        return Err(PairingError::TooLong.into());
    }
    let mut message = vec![0; length];
    recv.read_exact(&mut message)
        .await
        .map_err(RunError::connection)?;
    Ok(message)
}

/// Sends a run's last message, or its refusal, and waits a moment for the
/// peer to have it. Failing changes nothing for this side.
pub(crate) async fn finish(connection: &Connection, send: &mut SendStream, message: &[u8]) {
    let _ = timeout(DELIVERY, async {
        if write(send, message).await.is_ok() && send.finish().is_ok() {
            // The peer's acknowledgement, or the end of the connection.
            tokio::select! {
                _ = send.stopped() => {}
                _ = connection.closed() => {}
            }
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    /// The host's endpoint, and the helper's, is made this way: a socket on
    /// any other interface would answer from beyond the local network.
    #[tokio::test]
    async fn an_endpoint_on_subnets_listens_on_their_addresses_and_nowhere_else() {
        let loopback = Ipv4Addr::LOCALHOST.into();
        let endpoint = endpoint_on(&[Subnet::new(loopback, 8)], Vec::new())
            .await
            .unwrap();
        let bound: Vec<_> = endpoint.bound_sockets().iter().map(|s| s.ip()).collect();
        assert_eq!(bound, [loopback]);
        endpoint.close().await;
    }
}
