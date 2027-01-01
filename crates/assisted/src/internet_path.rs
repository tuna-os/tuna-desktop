//! The internet endpoint and its path rule (ADR 0037, delivery step 3a), over
//! which the existing pairing and session run.
//!
//! **Compiled only for tests** (`#[cfg(test)]` in `lib.rs`) until step 4 calls
//! it, so no normal build contains it. It is here to take step 3's
//! measurements; internet use is not built.
//!
//! An internet endpoint listens on the default route and has the one relay of
//! the person's [`RelaySetting`]. A path may be that relay or any IP address,
//! so a session here has no subnet check. Nothing is published or looked up:
//! no address lookup and no mDNS. The relay's certificate is verified against
//! the roots iroh compiles in.

use std::time::Duration;

use iroh::dns::DnsResolver;
use iroh::endpoint::{Builder, QuicTransportConfig};
use iroh::{Endpoint, EndpointAddr, NetReportConfig, RelayConfig, RelayMode};
use tokio::time::timeout;
use tuna_assist::{Invitation, Paired, Role};

use crate::helper;
use crate::host::{HostError, PairingHost, MAX_UNSTARTED_TOTAL};
use crate::internet::{InternetInvitation, Relay, RelaySetting};
use crate::session::{Session, Timing, SESSION_ALPN};
use crate::signer::IdentitySigner;
use crate::wire::{self, RunError, PAIRING_ALPN};

/// How many addresses a peer may offer for NAT traversal, down from iroh's 32.
/// 8 is the least iroh accepts (`QuicTransportConfigBuilder::
/// max_remote_nat_traversal_addresses` ignores less). It bounds how many
/// addresses a hostile peer can have probed. It does not bound the probes to
/// each: the 9 a round are a constant of noq-proto (ADR 0037, question 5).
const MAX_PROBED_ADDRESSES: u8 = 8;

/// How long a host is given to reach its relay.
const ONLINE: Duration = Duration::from_secs(10);

/// The host of `invitation` over the relay of `setting`, reached by its
/// [endpoint key](PairingHost::endpoint_key). It is returned once the relay has
/// taken it. It is never announced on the LAN.
pub(crate) async fn host<S: IdentitySigner + 'static>(
    invitation: Invitation,
    signer: S,
    setting: &RelaySetting,
) -> Result<PairingHost<S>, HostError> {
    let (_, builder) =
        builder(setting, vec![PAIRING_ALPN.to_vec()]).map_err(HostError::Endpoint)?;
    host_on(invitation, signer, builder).await
}

/// One run against the host of `invitation`, through the relay of `setting`,
/// keeping the session. The endpoint's key is new for every call, and it never
/// retries.
pub(crate) async fn join(
    invitation: InternetInvitation,
    signer: &impl IdentitySigner,
    setting: &RelaySetting,
    timing: Timing,
) -> Result<(Paired, Session), RunError> {
    let (relay, builder) = builder(setting, Vec::new())?;
    join_on(invitation, signer, relay, builder, timing).await
}

async fn host_on<S: IdentitySigner + 'static>(
    invitation: Invitation,
    signer: S,
    builder: Builder,
) -> Result<PairingHost<S>, HostError> {
    // No local subnets: the peer is off them by intent.
    let mut host = PairingHost::with(invitation, signer, online(builder), None).await?;
    // Any peer with the endpoint key can connect from anywhere, so the
    // connections that never start a run are counted.
    host.limit_unstarted_total(MAX_UNSTARTED_TOTAL);
    Ok(host)
}

async fn join_on(
    invitation: InternetInvitation,
    signer: &impl IdentitySigner,
    relay: &Relay,
    builder: Builder,
    timing: Timing,
) -> Result<(Paired, Session), RunError> {
    let (host, id, code) = invitation.into_parts();
    // The invitation names no relay: the host is looked for at the helper's.
    let address = EndpointAddr::new(host).with_relay_url(relay.url().clone());
    let (paired, link) = helper::dial(
        (address, id),
        code,
        signer,
        bind(builder),
        std::future::pending(),
        SESSION_ALPN,
    )
    .await?;
    Ok((paired, Session::start(Role::Helper, link, timing, None)))
}

/// The LAN endpoint's settings, which have no address lookup or port mapper,
/// with the chosen relay and the default route. An unset relay is refused here,
/// before anything is bound.
fn builder(setting: &RelaySetting, alpns: Vec<Vec<u8>>) -> Result<(&Relay, Builder), RunError> {
    let relay = setting
        .relay()
        .ok_or_else(|| RunError::Endpoint("no relay is set".into()))?;
    let mut config = RelayConfig::from(relay.url().clone());
    if let Some(token) = relay.token() {
        // iroh keeps its own copy, which it does not wipe.
        config = config.with_auth_token(token);
    }
    // The captive portal check is plain `http`, whatever the URL says. The
    // HTTPS probes of the relay stay: without them a network that blocks QUIC
    // finds no relay.
    let mut report = NetReportConfig::default();
    report.captive_portal_check = false;
    // The system's resolvers and no public ones behind them.
    let resolver = DnsResolver::builder()
        .with_system_defaults()
        .disable_fallback()
        .build();
    let builder = wire::builder_with(alpns, transport())
        .relay_mode(RelayMode::Custom(config.into()))
        .net_report_config(report)
        .dns_resolver(resolver);
    Ok((relay, builder))
}

fn transport() -> QuicTransportConfig {
    wire::transport_builder()
        .max_remote_nat_traversal_addresses(MAX_PROBED_ADDRESSES)
        .build()
}

async fn bind(builder: Builder) -> Result<Endpoint, RunError> {
    builder
        .bind()
        .await
        .map_err(|error| RunError::Endpoint(error.to_string()))
}

/// [`bind`], then waits for the relay: a host that it has not taken cannot be
/// reached.
async fn online(builder: Builder) -> Result<Endpoint, RunError> {
    let endpoint = bind(builder).await?;
    if timeout(ONLINE, endpoint.online()).await.is_err() {
        endpoint.close().await;
        return Err(RunError::Endpoint("the relay could not be reached".into()));
    }
    Ok(endpoint)
}

#[cfg(test)]
mod tests;
