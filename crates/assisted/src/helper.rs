use std::future::{pending, Future};
use std::net::SocketAddr;
use std::pin::pin;
use std::time::Instant;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, PublicKey, TransportAddr};
use tokio::time::{timeout_at, Instant as Deadline};
use tuna_assist::{
    Endpoints, Helper, HelperAwaitingClaim, InvitationCode, Paired, PairingError, Role, RUN_LIMIT,
};

use crate::discovery::{FoundHost, Subnet};
use crate::session::{Link, Session, Timing, SESSION_ALPN};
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
    let endpoint = wire::endpoint(bind, Vec::new());
    pair_until(host, code, signer, endpoint, pending()).await
}

/// [`pair`] with a host that [keeps the session](crate::PairingHost::run_session):
/// the connection stays open (ADR 0028, step 1).
pub async fn pair_session(
    host: &FoundHost,
    code: InvitationCode,
    signer: &impl IdentitySigner,
    bind: Option<SocketAddr>,
    timing: Timing,
) -> Result<(Paired, Session), RunError> {
    let endpoint = wire::endpoint(bind, Vec::new());
    pair_session_until(host, code, signer, endpoint, pending(), timing, None).await
}

/// [`pair_session`] on `endpoint`, given up when `stop` resolves as
/// [`pair_until`] is. `local` are the subnets the endpoint is bound on: the
/// session ends when a path leaves them.
pub(crate) async fn pair_session_until(
    host: &FoundHost,
    code: InvitationCode,
    signer: &impl IdentitySigner,
    endpoint: impl Future<Output = Result<Endpoint, RunError>>,
    stop: impl Future<Output = ()>,
    timing: Timing,
    local: Option<Vec<Subnet>>,
) -> Result<(Paired, Session), RunError> {
    let target = (address(host)?, host.invitation());
    let (paired, link) = dial(target, code, signer, endpoint, stop, SESSION_ALPN).await?;
    Ok((paired, Session::start(Role::Helper, link, timing, local)))
}

/// Where a host found on the LAN is dialled: its key and listed addresses.
fn address(host: &FoundHost) -> Result<EndpointAddr, RunError> {
    let key = PublicKey::from_bytes(&host.endpoint_key())
        .map_err(|error| RunError::Endpoint(error.to_string()))?;
    let addresses = host.addresses().iter().copied().map(TransportAddr::Ip);
    Ok(EndpointAddr::from_parts(key, addresses))
}

/// [`pair`] on `endpoint`, which is closed afterwards, given up when `stop`
/// resolves. The host is then sent the refusal.
///
/// `stop` is heeded only until the helper's last message is sent. From then on
/// the host may claim the invitation, so its answer is waited for: a pairing
/// the host made is never reported as stopped.
pub(crate) async fn pair_until(
    host: &FoundHost,
    code: InvitationCode,
    signer: &impl IdentitySigner,
    endpoint: impl Future<Output = Result<Endpoint, RunError>>,
    stop: impl Future<Output = ()>,
) -> Result<Paired, RunError> {
    let target = (address(host)?, host.invitation());
    let (paired, link) = dial(target, code, signer, endpoint, stop, PAIRING_ALPN).await?;
    link.connection.close(0u32.into(), b"");
    link.endpoint.close().await;
    Ok(paired)
}

/// One run on `alpn` with the host at an address, for an invitation
/// identifier. After an error `endpoint` is closed; otherwise the connection is
/// returned, still open.
pub(crate) async fn dial(
    (address, invitation): (EndpointAddr, [u8; 16]),
    code: InvitationCode,
    signer: &impl IdentitySigner,
    endpoint: impl Future<Output = Result<Endpoint, RunError>>,
    stop: impl Future<Output = ()>,
    alpn: &[u8],
) -> Result<(Paired, Link), RunError> {
    let deadline = Deadline::now() + RUN_LIMIT;
    let timed_out = |_| RunError::Pairing(PairingError::TimedOut);
    let endpoint = timeout_at(deadline, endpoint).await.map_err(timed_out)??;
    let opening = open(&endpoint, address, alpn, deadline);
    let result = run(&endpoint, opening, invitation, code, signer, deadline, stop).await;
    match result {
        Ok((paired, connection, send, recv)) => Ok((
            paired,
            Link {
                endpoint,
                connection,
                send,
                recv,
            },
        )),
        Err(error) => {
            endpoint.close().await;
            Err(error)
        }
    }
}

type Streams = (Connection, SendStream, RecvStream);

/// `connect` returns only once the handshake is complete. Never take the
/// early-data path (`into_0rtt`): ADR 0023, requirement 12.
async fn open(
    endpoint: &Endpoint,
    address: EndpointAddr,
    alpn: &[u8],
    deadline: Deadline,
) -> Result<Streams, RunError> {
    let opening = async {
        let connection = endpoint
            .connect(address, alpn)
            .await
            .map_err(RunError::connection)?;
        let streams = connection.open_bi().await;
        let (send, recv) = streams.map_err(RunError::connection)?;
        Ok::<_, RunError>((connection, send, recv))
    };
    timeout_at(deadline, opening)
        .await
        .map_err(|_| RunError::Pairing(PairingError::TimedOut))?
}

async fn run(
    endpoint: &Endpoint,
    opening: impl Future<Output = Result<Streams, RunError>>,
    invitation: [u8; 16],
    code: InvitationCode,
    signer: &impl IdentitySigner,
    deadline: Deadline,
    stop: impl Future<Output = ()>,
) -> Result<(Paired, Connection, SendStream, RecvStream), RunError> {
    let timed_out = |_| RunError::Pairing(PairingError::TimedOut);
    let mut stop = pin!(stop);
    let (connection, mut send, mut recv) = tokio::select! {
        biased;
        () = &mut stop => return Err(RunError::Stopped),
        opened = opening => opened?,
    };
    let ends = Endpoints {
        own: *endpoint.id().as_bytes(),
        peer: *connection.remote_id().as_bytes(),
    };
    let proving = prove(&mut send, &mut recv, ends, invitation, code, signer);
    let proved = tokio::select! {
        biased;
        () = &mut stop => Err(RunError::Stopped),
        proved = timeout_at(deadline, proving) => proved.map_err(timed_out).and_then(|p| p),
    };
    let result = match proved {
        Ok((helper, fifth)) => {
            let claiming = claim(&mut send, &mut recv, helper, &fifth);
            timeout_at(deadline, claiming)
                .await
                .map_err(timed_out)
                .and_then(|claimed| claimed)
        }
        Err(error) => Err(error),
    };
    match result {
        Ok(paired) => Ok((paired, connection, send, recv)),
        Err(error) => {
            refuse(&connection, &mut send, &error).await;
            connection.close(0u32.into(), b"");
            Err(error)
        }
    }
}

/// Tells the host that the run is over, unless it was the host that said so.
async fn refuse(connection: &Connection, send: &mut SendStream, error: &RunError) {
    if *error != RunError::Pairing(PairingError::Refused) {
        wire::finish(connection, send, PairingError::Refused.refusal()).await;
    }
}

/// The handshake up to message 5, which is returned unsent.
async fn prove(
    send: &mut SendStream,
    recv: &mut RecvStream,
    ends: Endpoints,
    invitation: [u8; 16],
    code: InvitationCode,
    signer: &impl IdentitySigner,
) -> Result<(HelperAwaitingClaim, Vec<u8>), RunError> {
    let (helper, first) = Helper::start(code, invitation, ends, signer.identity(), Instant::now())?;
    wire::write(send, &first).await?;
    let (helper, third) = helper.receive(&wire::read(recv).await?, Instant::now())?;
    wire::write(send, &third).await?;
    let helper = helper.receive(&wire::read(recv).await?, Instant::now())?;
    let signature = signer.sign(helper.request()).await?;
    Ok(helper.sign(&signature, Instant::now())?)
}

/// Sends message 5, on which the host claims, and reads its answer.
async fn claim(
    send: &mut SendStream,
    recv: &mut RecvStream,
    helper: HelperAwaitingClaim,
    fifth: &[u8],
) -> Result<Paired, RunError> {
    wire::write(send, fifth).await?;
    Ok(helper.receive(&wire::read(recv).await?, Instant::now())?)
}
