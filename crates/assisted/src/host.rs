use std::fmt;
use std::future::{pending, Future};
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, Incoming, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr};
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::{timeout, timeout_at, Instant as Deadline};
use tuna_assist::{
    ClaimError, EndReason, Endpoints, Host, Invitation, Paired, PairingError, Role, State,
    RUN_LIMIT,
};

use crate::discovery::Subnet;
use crate::mdns;
use crate::session::{Link, Session, Timing, SESSION_ALPN};
use crate::signer::IdentitySigner;
use crate::wire::{self, RunError, PAIRING_ALPN};

/// How many connections may be open that have not started a run with message 1.
/// A further one is refused.
pub const MAX_UNSTARTED: usize = 4;

/// On the internet path, how many connections that never sent message 1 an
/// invitation serves in all. A further one is refused, so a peer that holds the
/// host's endpoint key cannot keep the places of [`MAX_UNSTARTED`] for the
/// invitation's whole life. The LAN path has no such limit. Compiled only for
/// tests, like its one user, `internet_path`.
#[cfg(test)]
pub(crate) const MAX_UNSTARTED_TOTAL: usize = 16;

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
    /// Set once the invitation is claimed or cancelled: the runs still in
    /// progress are to refuse their peers.
    over: watch::Sender<bool>,
    /// The winner's connection is kept open, as a session.
    keep: bool,
    /// The subnets the endpoint is bound on, if it was bound on any: a session
    /// ends when a path leaves them.
    local: Option<Vec<Subnet>>,
    /// Limits the connections that end without message 1, if it is set.
    unstarted_limit: Option<usize>,
    /// How many connections were accepted and have not sent message 1, whether
    /// they are still waiting for it or ended without it.
    unstarted_total: AtomicUsize,
}

impl<S> Shared<S> {
    /// Never held across an await.
    fn invitation(&self) -> MutexGuard<'_, Invitation> {
        self.invitation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Starts to announce. What it returns stops that when dropped.
type Announcer = Box<dyn FnOnce(&Endpoint, [u8; 16]) -> Result<Box<dyn Send>, RunError> + Send>;

/// The host of one invitation, on an endpoint with a key made for it.
///
/// Dropping it, or the future of [`run`](Self::run), cancels the invitation.
pub struct PairingHost<S> {
    shared: Shared<S>,
    events: mpsc::UnboundedReceiver<HostEvent>,
    announcer: Option<Announcer>,
    /// Stops [`announce_with`](Self::announce_with)'s announcement when dropped.
    announced: Option<Box<dyn Send>>,
}

impl<S: IdentitySigner + 'static> PairingHost<S> {
    /// Opens an endpoint for `invitation`. `bind` limits it to one local
    /// address.
    pub async fn bind(
        invitation: Invitation,
        signer: S,
        bind: Option<SocketAddr>,
    ) -> Result<Self, HostError> {
        let endpoint = wire::endpoint(bind, vec![PAIRING_ALPN.to_vec()]);
        Self::with(invitation, signer, endpoint, None).await
    }

    /// Opens an endpoint for `invitation` that listens on the addresses of
    /// `subnets` and nowhere else.
    pub(crate) async fn bind_on(
        invitation: Invitation,
        signer: S,
        subnets: &[Subnet],
    ) -> Result<Self, HostError> {
        let endpoint = wire::endpoint_on(subnets, vec![PAIRING_ALPN.to_vec()]);
        Self::with(invitation, signer, endpoint, Some(subnets.to_vec())).await
    }

    pub(crate) async fn with(
        invitation: Invitation,
        signer: S,
        endpoint: impl Future<Output = Result<Endpoint, RunError>>,
        local: Option<Vec<Subnet>>,
    ) -> Result<Self, HostError> {
        if invitation.host() != signer.identity() {
            return Err(HostError::WrongIdentity);
        }
        let endpoint = endpoint.await.map_err(HostError::Endpoint)?;
        let (send, events) = mpsc::unbounded_channel();
        Ok(Self {
            shared: Shared {
                endpoint,
                invitation: Mutex::new(invitation),
                signer,
                events: send,
                over: watch::Sender::new(false),
                keep: false,
                local,
                unstarted_limit: None,
                unstarted_total: AtomicUsize::new(0),
            },
            events,
            announcer: None,
            announced: None,
        })
    }

    /// Refuses new connections once `limit` have ended without message 1.
    #[cfg(test)]
    pub(crate) fn limit_unstarted_total(&mut self, limit: usize) {
        self.shared.unstarted_limit = Some(limit);
    }

    /// Has [`run`](Self::run) announce the invitation over mDNS, for as long
    /// as it is waiting: its identifier, the endpoint's key and its addresses,
    /// and nothing else (ADR 0023, requirement 6).
    pub fn announce_on_lan(&mut self) {
        self.announcer = Some(Box::new(|endpoint, invitation| {
            Ok(Box::new(mdns::announce(endpoint, invitation)?))
        }));
    }

    /// Announces at once, with `announce`, so that a failure is known before
    /// the code is given out. [`run`](Self::run) still stops it.
    pub(crate) fn announce_with(
        &mut self,
        announce: impl FnOnce(&Endpoint, [u8; 16]) -> Result<Box<dyn Send>, RunError>,
    ) -> Result<(), RunError> {
        let id = self.shared.invitation().id();
        self.announced = Some(announce(&self.shared.endpoint, id)?);
        Ok(())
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
    pub async fn run(self, report: impl FnMut(HostEvent) + Send) -> Result<Paired, HostError> {
        self.run_until(pending(), report).await
    }

    /// [`run`](Self::run) on [`SESSION_ALPN`] instead of pairing's: the
    /// helper's connection stays open as a [`Session`] (ADR 0028, step 1).
    pub async fn run_session(
        self,
        timing: Timing,
        report: impl FnMut(HostEvent) + Send,
    ) -> Result<(Paired, Session), HostError> {
        self.run_session_until(pending(), timing, report).await
    }

    /// [`run_session`](Self::run_session), cancelling the invitation when
    /// `stop` resolves, as [`run_until`](Self::run_until) does.
    pub(crate) async fn run_session_until(
        mut self,
        stop: impl Future<Output = ()> + Send,
        timing: Timing,
        report: impl FnMut(HostEvent) + Send,
    ) -> Result<(Paired, Session), HostError> {
        self.shared.keep = true;
        // Before the first connection is accepted, so none pairs without one.
        self.shared.endpoint.set_alpns(vec![SESSION_ALPN.to_vec()]);
        let (paired, session) = self.serve_until(stop, timing, report).await?;
        // There is always one for a host that keeps it.
        let lost = || HostError::Endpoint(RunError::Connection("no session".into()));
        Ok((paired, session.ok_or_else(lost)?))
    }

    /// [`run`](Self::run), cancelling the invitation when `stop` resolves:
    /// helpers in a run are sent the refusal before the endpoint closes. It
    /// does nothing to an invitation already claimed, which is returned.
    pub(crate) async fn run_until(
        self,
        stop: impl Future<Output = ()> + Send,
        report: impl FnMut(HostEvent) + Send,
    ) -> Result<Paired, HostError> {
        let served = self.serve_until(stop, Timing::default(), report).await;
        served.map(|(paired, _)| paired)
    }

    /// `timing` is that of the session, if one is kept.
    async fn serve_until(
        self,
        stop: impl Future<Output = ()> + Send,
        timing: Timing,
        mut report: impl FnMut(HostEvent) + Send,
    ) -> Result<(Paired, Option<Session>), HostError> {
        let Self {
            shared,
            mut events,
            announcer,
            announced,
        } = self;
        let shared = Arc::new(shared);
        // Dropped, and so stopped, as soon as the invitation stops waiting.
        let mut announcement = announced;
        let waiting = shared.invitation().state(Instant::now()) == State::Waiting;
        if let Some(announce) = announcer.filter(|_| waiting) {
            let id = shared.invitation().id();
            match announce(&shared.endpoint, id) {
                Ok(started) => announcement = Some(started),
                Err(error) => {
                    shared.endpoint.close().await;
                    return Err(HostError::Endpoint(error));
                }
            }
        }
        let unstarted = Arc::new(Semaphore::new(MAX_UNSTARTED));
        let mut runs: JoinSet<Option<(Paired, Option<Link>)>> = JoinSet::new();
        let mut check = tokio::time::interval(CHECK);
        let mut stop = pin!(stop);
        let mut stopped = false;
        let result = loop {
            let state = shared.invitation().state(Instant::now());
            if state != State::Waiting {
                // Even if a connection lives on.
                announcement = None;
            }
            let ended = match state {
                State::Ended(reason) => Some(reason),
                State::Waiting | State::Claimed(_) => None,
            };
            if let Some(reason) = ended {
                // Let the runs in progress end by themselves and tell their
                // peers, unless the invitation is cancelled.
                if reason != EndReason::Cancelled && !stopped {
                    tokio::select! {
                        () = async { while runs.join_next().await.is_some() {} } => {}
                        () = &mut stop => {}
                    }
                }
                break Err(HostError::Ended(reason));
            }
            tokio::select! {
                biased;
                () = &mut stop, if !stopped => {
                    stopped = true;
                    // Under one lock, so that no claim falls in between.
                    let mut invitation = shared.invitation();
                    let now = Instant::now();
                    if !matches!(invitation.state(now), State::Claimed(_)) {
                        invitation.cancel(now);
                    }
                }
                Some(event) = events.recv() => report(event),
                Some(run) = runs.join_next() => {
                    if let Ok(Some((paired, link))) = run {
                        // At once: the helper's silence limit is running, and
                        // the runs still to be refused may take longer.
                        let session = link.map(|link: Link| {
                            Session::start(Role::Host, link, timing, shared.local.clone())
                        });
                        break Ok((paired, session));
                    }
                }
                incoming = shared.endpoint.accept() => {
                    let Some(incoming) = incoming else {
                        let error = RunError::Endpoint("it was closed".into());
                        break Err(HostError::Endpoint(error));
                    };
                    match Arc::clone(&unstarted).try_acquire_owned() {
                        // Counted when accepted, so that runs in flight
                        // cannot take the total past the limit.
                        Ok(place) => {
                            let before = shared.unstarted_total.fetch_add(1, Ordering::SeqCst);
                            if shared.unstarted_limit.is_some_and(|limit| before >= limit) {
                                shared.unstarted_total.fetch_sub(1, Ordering::SeqCst);
                                incoming.refuse();
                            } else {
                                runs.spawn(serve(Arc::clone(&shared), incoming, place));
                            }
                        }
                        Err(_) => incoming.refuse(),
                    }
                }
                _ = check.tick() => {}
            }
        };
        // Before the endpoint closes.
        drop(announcement);
        // Each helper still in a run gets its refusal. A stalled one is not
        // waited for longer than a delivery takes.
        shared.over.send_replace(true);
        let _ = timeout(wire::DELIVERY, async {
            while runs.join_next().await.is_some() {}
        })
        .await;
        runs.shutdown().await;
        while let Ok(event) = events.try_recv() {
            report(event);
        }
        // A session closes it when it ends.
        if !matches!(result, Ok((_, Some(_)))) {
            shared.endpoint.close().await;
        }
        result
    }
}

/// One incoming connection, from its handshake to the end of its run.
async fn serve<S: IdentitySigner>(
    shared: Arc<Shared<S>>,
    incoming: Incoming,
    place: OwnedSemaphorePermit,
) -> Option<(Paired, Option<Link>)> {
    let mut place = Some(place);
    let result = connection(&shared, incoming, &mut place).await;
    // The place is still held if message 1 never came, and it stays counted.
    if place.is_none() {
        shared.unstarted_total.fetch_sub(1, Ordering::SeqCst);
    }
    match result {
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
    place: &mut Option<OwnedSemaphorePermit>,
) -> Result<(Paired, Option<Link>), RunError> {
    let deadline = Deadline::now() + RUN_LIMIT;
    let timed_out = |_| RunError::Pairing(PairingError::TimedOut);
    let lost = || {
        let lost = match shared.invitation().state(Instant::now()) {
            State::Ended(reason) => ClaimError::Ended(reason),
            State::Waiting | State::Claimed(_) => ClaimError::AlreadyClaimed,
        };
        RunError::Pairing(PairingError::Claim(lost))
    };
    let mut over = shared.over.subscribe();
    // Kept until a run starts, or else for as long as the connection is held.
    let opening = async {
        // Awaiting `Accepting` waits for the whole handshake. Never take the
        // early-data path (`into_0rtt`): ADR 0023, requirement 12. Early data
        // of a replayed handshake is then never read, because it never
        // completes.
        let accepting = incoming.accept().map_err(RunError::connection)?;
        let connection = accepting.await.map_err(RunError::connection)?;
        let streams = connection.accept_bi().await;
        let (send, recv) = streams.map_err(RunError::connection)?;
        Ok::<_, RunError>((connection, send, recv))
    };
    let (connection, mut send, mut recv) = tokio::select! {
        opened = timeout_at(deadline, opening) => opened.map_err(timed_out)??,
        // No stream yet, so there is nothing to send a refusal on.
        () = until_over(&mut over) => return Err(lost()),
    };
    let exchange = exchange(shared, &connection, &mut send, &mut recv, place);
    let result = tokio::select! {
        result = timeout_at(deadline, exchange) => result.map_err(timed_out).and_then(|r| r),
        () = until_over(&mut over) => Err(lost()),
    };
    match result {
        Ok((paired, last)) if shared.keep => {
            // Claimed now. A write that fails or blocks leaves a session that
            // ends by itself.
            let _ = timeout(wire::DELIVERY, wire::write(&mut send, &last)).await;
            let link = Link {
                endpoint: shared.endpoint.clone(),
                connection,
                send,
                recv,
            };
            Ok((paired, Some(link)))
        }
        Ok((paired, last)) => {
            // Claimed now, whether or not the last message arrives.
            wire::finish(&connection, &mut send, &last).await;
            Ok((paired, None))
        }
        Err(error) => {
            if error != RunError::Pairing(PairingError::Refused) {
                wire::finish(&connection, &mut send, PairingError::Refused.refusal()).await;
            }
            Err(error)
        }
    }
}

/// Returns once the invitation is claimed or cancelled.
async fn until_over(over: &mut watch::Receiver<bool>) {
    // It fails only if the sender is gone, and the sender outlives every run.
    let _ = over.wait_for(|over| *over).await;
}

/// The handshake up to the claim. Returns message 6, still to be sent.
async fn exchange<S: IdentitySigner>(
    shared: &Shared<S>,
    connection: &Connection,
    send: &mut SendStream,
    recv: &mut RecvStream,
    place: &mut Option<OwnedSemaphorePermit>,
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
    drop(place.take());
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

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use iroh::endpoint::{ConnectOptions, QuicTransportConfig, VarInt};
    use p2panda_core::{Signature, SigningKey, VerifyingKey};
    use tokio::task::JoinHandle;
    use tokio::time::timeout;
    use tuna_assist::{Helper, InvitationCode, SigningRequest, LIFETIME, MAX_ATTEMPTS};

    use super::*;
    use crate::{pair, FoundHost, HostList, SignError, Subnet};

    const WAIT: Duration = Duration::from_secs(30);

    struct Key(SigningKey);

    impl IdentitySigner for Key {
        fn identity(&self) -> VerifyingKey {
            self.0.verifying_key()
        }

        async fn sign(&self, request: &SigningRequest) -> Result<Signature, SignError> {
            Ok(self.0.sign(&request.signed_bytes(&self.identity())))
        }
    }

    fn loopback() -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
    }

    /// How often announcing started and stopped.
    #[derive(Clone, Default)]
    struct Probe {
        started: Arc<AtomicUsize>,
        stopped: Arc<AtomicUsize>,
    }

    impl Probe {
        fn counts(&self) -> (usize, usize) {
            (
                self.started.load(Ordering::SeqCst),
                self.stopped.load(Ordering::SeqCst),
            )
        }

        /// Stands in for mDNS.
        fn watch(&self, host: &mut PairingHost<Key>) {
            struct Stops(Arc<AtomicUsize>);
            impl Drop for Stops {
                fn drop(&mut self) {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
            }
            let probe = self.clone();
            host.announcer = Some(Box::new(move |_, _| {
                probe.started.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(Stops(probe.stopped)))
            }));
        }

        async fn until(&self, counts: (usize, usize)) {
            timeout(WAIT, async {
                while self.counts() != counts {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
    }

    async fn host(made: Instant) -> (PairingHost<Key>, Option<String>) {
        let key = Key(SigningKey::generate());
        let mut invitation = Invitation::new(key.identity(), made).unwrap();
        let code = invitation.code(made).map(|c| c.reveal().to_string());
        let host = PairingHost::bind(invitation, key, Some(loopback()))
            .await
            .unwrap();
        (host, code)
    }

    fn found(host: &PairingHost<Key>) -> FoundHost {
        let mut list = HostList::new(vec![Subnet::new(Ipv4Addr::LOCALHOST.into(), 8)]);
        let id = host.shared.invitation().id();
        let key = iroh::PublicKey::from_bytes(&host.endpoint_key()).unwrap();
        let address = iroh::TransportAddr::Ip(host.sockets()[0]);
        list.add(id, &EndpointAddr::from_parts(key, [address]));
        list.hosts()[0].clone()
    }

    fn run(host: PairingHost<Key>) -> JoinHandle<Result<Paired, HostError>> {
        tokio::spawn(host.run(|_| {}))
    }

    async fn outcome(run: JoinHandle<Result<Paired, HostError>>) -> Result<Paired, HostError> {
        timeout(WAIT, run).await.unwrap().unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn announcing_stops_when_the_invitation_is_claimed() {
        let (mut host, code) = host(Instant::now()).await;
        let probe = Probe::default();
        probe.watch(&mut host);
        let target = found(&host);
        let run = run(host);
        probe.until((1, 0)).await;
        let code: InvitationCode = code.unwrap().parse().unwrap();
        let helper = Key(SigningKey::generate());
        pair(&target, code, &helper, Some(loopback()))
            .await
            .unwrap();
        outcome(run).await.unwrap();
        assert_eq!(probe.counts(), (1, 1));
    }

    /// A connection of our own to `host`, to leave hanging. It takes no more
    /// than `window` bytes on a stream that it does not read.
    async fn hanging(host: &FoundHost, window: u32) -> (Endpoint, Connection) {
        let endpoint = wire::endpoint(Some(loopback()), Vec::new()).await.unwrap();
        let transport = QuicTransportConfig::builder()
            .stream_receive_window(VarInt::from_u32(window))
            .build();
        let key = iroh::PublicKey::from_bytes(&host.endpoint_key()).unwrap();
        let address = iroh::TransportAddr::Ip(host.addresses()[0]);
        let connection = endpoint
            .connect_with_opts(
                EndpointAddr::from_parts(key, [address]),
                PAIRING_ALPN,
                ConnectOptions::new().with_transport_config(transport),
            )
            .await
            .unwrap()
            .await
            .unwrap();
        (endpoint, connection)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_claimed_invitation_is_unannounced_before_a_stalled_loser_is_given_up() {
        let (mut host, code) = host(Instant::now()).await;
        let probe = Probe::default();
        probe.watch(&mut host);
        let target = found(&host);
        let run = run(host);
        let code = code.unwrap();
        // Room for message 2 and nothing more, so no refusal can follow it.
        let (endpoint, connection) = hanging(&target, 50).await;
        let (mut send, _recv) = connection.open_bi().await.unwrap();
        let ends = Endpoints {
            own: *endpoint.id().as_bytes(),
            peer: target.endpoint_key(),
        };
        let identity = SigningKey::generate().verifying_key();
        let (_loser, first) = Helper::start(
            code.parse().unwrap(),
            target.invitation(),
            ends,
            identity,
            Instant::now(),
        )
        .unwrap();
        wire::write(&mut send, &first).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;

        let helper = Key(SigningKey::generate());
        let began = Instant::now();
        pair(&target, code.parse().unwrap(), &helper, Some(loopback()))
            .await
            .unwrap();
        probe.until((1, 1)).await;
        // Well within the time the loser's refusal is given.
        assert!(began.elapsed() < wire::DELIVERY);
        assert!(!run.is_finished(), "the loser is still being told");
        outcome(run).await.unwrap();
        assert!(began.elapsed() < RUN_LIMIT);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn announcing_stops_on_expiry_while_a_connection_lives_on() {
        // Two seconds of its lifetime are left.
        let made = Instant::now()
            .checked_sub(LIFETIME - Duration::from_secs(2))
            .unwrap();
        let (mut host, _) = host(made).await;
        let probe = Probe::default();
        probe.watch(&mut host);
        let target = found(&host);
        let run = run(host);
        let _silent = hanging(&target, 0).await;
        probe.until((1, 1)).await;
        assert!(!run.is_finished(), "the silent connection is still served");
        let ended = HostError::Ended(EndReason::Expired);
        assert_eq!(outcome(run).await.unwrap_err(), ended);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn announcing_stops_when_the_attempts_are_spent() {
        let (mut host, code) = host(Instant::now()).await;
        let probe = Probe::default();
        probe.watch(&mut host);
        let target = found(&host);
        let run = run(host);
        let mut wrong = code.unwrap();
        let last = if wrong.pop() == Some('0') { '2' } else { '0' };
        wrong.push(last);
        for _ in 0..MAX_ATTEMPTS {
            assert_eq!(probe.counts().1, 0);
            let helper = Key(SigningKey::generate());
            let code = wrong.parse().unwrap();
            pair(&target, code, &helper, Some(loopback()))
                .await
                .unwrap_err();
        }
        let ended = HostError::Ended(EndReason::TooManyWrongCodes);
        assert_eq!(outcome(run).await.unwrap_err(), ended);
        assert_eq!(probe.counts(), (1, 1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn announcing_stops_when_the_invitation_expires() {
        // Two seconds of its lifetime are left.
        let made = Instant::now()
            .checked_sub(LIFETIME - Duration::from_secs(2))
            .unwrap();
        let (mut host, _) = host(made).await;
        let probe = Probe::default();
        probe.watch(&mut host);
        let run = run(host);
        probe.until((1, 1)).await;
        let ended = HostError::Ended(EndReason::Expired);
        assert_eq!(outcome(run).await.unwrap_err(), ended);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_invitation_is_never_announced() {
        let (mut host, _) = host(Instant::now()).await;
        let probe = Probe::default();
        probe.watch(&mut host);
        host.shared.invitation().cancel(Instant::now());
        let ended = HostError::Ended(EndReason::Cancelled);
        assert_eq!(outcome(run(host)).await.unwrap_err(), ended);
        assert_eq!(probe.counts(), (0, 0));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn announcing_stops_when_the_host_is_dropped() {
        let (mut host, _) = host(Instant::now()).await;
        let probe = Probe::default();
        probe.watch(&mut host);
        // Dropping the future of `run` is how a running host is cancelled.
        let run = run(host);
        probe.until((1, 0)).await;
        run.abort();
        probe.until((1, 1)).await;
    }
}
