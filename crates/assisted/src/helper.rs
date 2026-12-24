use std::net::SocketAddr;
use std::time::Instant;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, PublicKey, TransportAddr};
use tokio::time::{timeout_at, Instant as Deadline};
use tuna_assist::{Endpoints, Helper, InvitationCode, Paired, PairingError, RUN_LIMIT};

use crate::discovery::FoundHost;
use crate::signer::IdentitySigner;
use crate::wire::{self, RunError, PAIRING_ALPN};

/// Makes one run against the host the person chose.
///
/// It takes the code by value and never retries: a second try is the person's
/// to start, with the code typed again. Each call has a new endpoint with a new
/// key, so hosts cannot recognise the helper by it. `bind` limits the endpoint
/// to one local address.
///
/// A [`FoundHost`] comes only from a [`HostList`](crate::HostList), so its
/// addresses have passed the local-subnet filter.
pub async fn pair(
    host: &FoundHost,
    code: InvitationCode,
    signer: &impl IdentitySigner,
    bind: Option<SocketAddr>,
) -> Result<Paired, RunError> {
    let deadline = Deadline::now() + RUN_LIMIT;
    let timed_out = |_| RunError::Pairing(PairingError::TimedOut);
    let key = PublicKey::from_bytes(&host.endpoint_key())
        .map_err(|error| RunError::Endpoint(error.to_string()))?;
    let address =
        EndpointAddr::from_parts(key, host.addresses().iter().copied().map(TransportAddr::Ip));
    let endpoint = timeout_at(deadline, wire::endpoint(bind, Vec::new()))
        .await
        .map_err(timed_out)??;
    let result = run(&endpoint, address, host, code, signer, deadline).await;
    endpoint.close().await;
    result
}

async fn run(
    endpoint: &Endpoint,
    address: EndpointAddr,
    host: &FoundHost,
    code: InvitationCode,
    signer: &impl IdentitySigner,
    deadline: Deadline,
) -> Result<Paired, RunError> {
    let timed_out = |_| RunError::Pairing(PairingError::TimedOut);
    // `connect` returns only once the handshake is complete. Never take the
    // early-data path (`into_0rtt`): ADR 0023, requirement 12.
    let connection = timeout_at(deadline, endpoint.connect(address, PAIRING_ALPN))
        .await
        .map_err(timed_out)?
        .map_err(RunError::connection)?;
    let (mut send, mut recv) = timeout_at(deadline, connection.open_bi())
        .await
        .map_err(timed_out)?
        .map_err(RunError::connection)?;
    let ends = Endpoints {
        own: *endpoint.id().as_bytes(),
        peer: *connection.remote_id().as_bytes(),
    };
    let exchange = exchange(&mut send, &mut recv, ends, host, code, signer);
    let result = timeout_at(deadline, exchange)
        .await
        .map_err(timed_out)
        .and_then(|result| result);
    if let Err(error) = &result {
        refuse(&connection, &mut send, error).await;
    }
    connection.close(0u32.into(), b"");
    result
}

/// Tells the host that the run is over, unless it was the host that said so.
async fn refuse(connection: &Connection, send: &mut SendStream, error: &RunError) {
    if *error != RunError::Pairing(PairingError::Refused) {
        wire::finish(connection, send, PairingError::Refused.refusal()).await;
    }
}

async fn exchange(
    send: &mut SendStream,
    recv: &mut RecvStream,
    ends: Endpoints,
    host: &FoundHost,
    code: InvitationCode,
    signer: &impl IdentitySigner,
) -> Result<Paired, RunError> {
    let (helper, first) = Helper::start(
        code,
        host.invitation(),
        ends,
        signer.identity(),
        Instant::now(),
    )?;
    wire::write(send, &first).await?;
    let (helper, third) = helper.receive(&wire::read(recv).await?, Instant::now())?;
    wire::write(send, &third).await?;
    let helper = helper.receive(&wire::read(recv).await?, Instant::now())?;
    let signature = signer.sign(helper.request()).await?;
    let (helper, fifth) = helper.sign(&signature, Instant::now())?;
    wire::write(send, &fifth).await?;
    Ok(helper.receive(&wire::read(recv).await?, Instant::now())?)
}
