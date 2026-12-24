use std::fmt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, Incoming, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::{timeout_at, Instant as Deadline};
use tuna_assist::{EndReason, Endpoints, Host, Invitation, Paired, PairingError, State, RUN_LIMIT};

use crate::signer::IdentitySigner;
use crate::wire::{self, RunError, PAIRING_ALPN};

/// How many connections may be open that have not started a run with message 1.
/// A further one is refused.
pub const MAX_UNSTARTED: usize = 4;

/// How often a waiting host looks whether its invitation has ended.
const CHECK: Duration = Duration::from_millis(200);

/// What the host's own user may be told while it waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEvent {
    /// A helper sent message 1, and one of the invitation's attempts is spent.
    Started { helper_endpoint: [u8; 32] },
    /// A connection or run ended without pairing.
    Failed(RunError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    /// The signer's identity key is not the invitation's host.
    WrongIdentity,
    Endpoint(RunError),
    /// The invitation ended without a helper.
    Ended(EndReason),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongIdentity => f.write_str("the invitation is for another identity key"),
            Self::Endpoint(error) => error.fmt(f),
            Self::Ended(reason) => reason.fmt(f),
        }
    }
}

impl std::error::Error for HostError {}

/// What every run of one host shares.
struct Shared<S> {
    endpoint: Endpoint,
    invitation: Mutex<Invitation>,
    signer: S,
    events: mpsc::UnboundedSender<HostEvent>,
}

impl<S> Shared<S> {
    /// Never held across an await.
    fn invitation(&self) -> MutexGuard<'_, Invitation> {
        self.invitation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The host of one invitation, on an endpoint with a key made for it.
///
/// Dropping it, or the future of [`run`](Self::run), cancels the invitation.
pub struct PairingHost<S> {
    shared: Shared<S>,
    events: mpsc::UnboundedReceiver<HostEvent>,
}

impl<S: IdentitySigner + 'static> PairingHost<S> {
    /// Opens an endpoint for `invitation`. `bind` limits it to one local
    /// address.
    pub async fn bind(
        invitation: Invitation,
        signer: S,
        bind: Option<SocketAddr>,
    ) -> Result<Self, HostError> {
        if invitation.host() != signer.identity() {
            return Err(HostError::WrongIdentity);
        }
        let endpoint = wire::endpoint(bind, vec![PAIRING_ALPN.to_vec()])
            .await
            .map_err(HostError::Endpoint)?;
        let (send, events) = mpsc::unbounded_channel();
        Ok(Self {
            shared: Shared {
                endpoint,
                invitation: Mutex::new(invitation),
                signer,
                events: send,
            },
            events,
        })
    }

    /// The key to announce with the invitation identifier.
    pub fn endpoint_key(&self) -> [u8; 32] {
        *self.shared.endpoint.id().as_bytes()
    }

    /// The endpoint's key and the addresses it can be reached at.
    pub fn address(&self) -> EndpointAddr {
        self.shared.endpoint.addr()
    }

    /// The local sockets the endpoint listens on.
    pub fn sockets(&self) -> Vec<SocketAddr> {
        self.shared.endpoint.bound_sockets()
    }

    /// Serves helpers until one claims the invitation or it ends.
    pub async fn run(self, mut report: impl FnMut(HostEvent) + Send) -> Result<Paired, HostError> {
        let Self { shared, mut events } = self;
        let shared = Arc::new(shared);
        let unstarted = Arc::new(Semaphore::new(MAX_UNSTARTED));
        let mut runs = JoinSet::new();
        let mut check = tokio::time::interval(CHECK);
        let result = loop {
            let ended = match shared.invitation().state(Instant::now()) {
                State::Ended(reason) => Some(reason),
                State::Waiting | State::Claimed(_) => None,
            };
            if let Some(reason) = ended {
                // Let the runs in progress tell their peers.
                while runs.join_next().await.is_some() {}
                break Err(HostError::Ended(reason));
            }
            tokio::select! {
                biased;
                Some(event) = events.recv() => report(event),
                Some(run) = runs.join_next() => {
                    if let Ok(Some(paired)) = run {
                        break Ok(paired);
                    }
                }
                incoming = shared.endpoint.accept() => {
                    let Some(incoming) = incoming else {
                        let error = RunError::Endpoint("it was closed".into());
                        break Err(HostError::Endpoint(error));
                    };
                    match Arc::clone(&unstarted).try_acquire_owned() {
                        Ok(place) => {
                            runs.spawn(serve(Arc::clone(&shared), incoming, place));
                        }
                        Err(_) => incoming.refuse(),
                    }
                }
                _ = check.tick() => {}
            }
        };
        runs.shutdown().await;
        while let Ok(event) = events.try_recv() {
            report(event);
        }
        shared.endpoint.close().await;
        result
    }
}

/// One incoming connection, from its handshake to the end of its run.
async fn serve<S: IdentitySigner>(
    shared: Arc<Shared<S>>,
    incoming: Incoming,
    place: OwnedSemaphorePermit,
) -> Option<Paired> {
    match connection(&shared, incoming, place).await {
        Ok(paired) => Some(paired),
        Err(error) => {
            let _ = shared.events.send(HostEvent::Failed(error));
            None
        }
    }
}

async fn connection<S: IdentitySigner>(
    shared: &Shared<S>,
    incoming: Incoming,
    place: OwnedSemaphorePermit,
) -> Result<Paired, RunError> {
    let deadline = Deadline::now() + RUN_LIMIT;
    let timed_out = |_| RunError::Pairing(PairingError::TimedOut);
    // Awaiting `Accepting` waits for the whole handshake. Never take the
    // early-data path (`into_0rtt`): ADR 0023, requirement 12. Early data of a
    // replayed handshake is then never read, because it never completes.
    let accepting = incoming.accept().map_err(RunError::connection)?;
    let connection = timeout_at(deadline, accepting)
        .await
        .map_err(timed_out)?
        .map_err(RunError::connection)?;
    let (mut send, mut recv) = timeout_at(deadline, connection.accept_bi())
        .await
        .map_err(timed_out)?
        .map_err(RunError::connection)?;
    let exchange = exchange(shared, &connection, &mut send, &mut recv, place);
    let result = timeout_at(deadline, exchange)
        .await
        .map_err(timed_out)
        .and_then(|result| result);
    match result {
        Ok((paired, last)) => {
            // Claimed now, whether or not the last message arrives.
            wire::finish(&connection, &mut send, &last).await;
            Ok(paired)
        }
        Err(error) => {
            if error != RunError::Pairing(PairingError::Refused) {
                wire::finish(&connection, &mut send, PairingError::Refused.refusal()).await;
            }
            Err(error)
        }
    }
}

/// The handshake up to the claim. Returns message 6, still to be sent.
async fn exchange<S: IdentitySigner>(
    shared: &Shared<S>,
    connection: &Connection,
    send: &mut SendStream,
    recv: &mut RecvStream,
    place: OwnedSemaphorePermit,
) -> Result<(Paired, Vec<u8>), RunError> {
    // Both keys are the connection's own, never taken from a message.
    let helper_endpoint = *connection.remote_id().as_bytes();
    let ends = Endpoints {
        own: *shared.endpoint.id().as_bytes(),
        peer: helper_endpoint,
    };
    let first = wire::read(recv).await?;
    let (host, second) = Host::start(&mut shared.invitation(), ends, &first, Instant::now())?;
    // A run has started: the invitation now limits how many there are.
    drop(place);
    let _ = shared.events.send(HostEvent::Started { helper_endpoint });
    wire::write(send, &second).await?;
    let third = wire::read(recv).await?;
    let (host, fourth) = host.receive(&mut shared.invitation(), &third, Instant::now())?;
    wire::write(send, &fourth).await?;
    let fifth = wire::read(recv).await?;
    let host = host.receive(&mut shared.invitation(), &fifth, Instant::now())?;
    let signature = shared.signer.sign(host.request()).await?;
    Ok(host.sign(&mut shared.invitation(), &signature, Instant::now())?)
}
