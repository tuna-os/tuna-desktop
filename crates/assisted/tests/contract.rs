//! LAN pairing over loopback with direct addresses (ADR 0023, step 3a).
//!
//! Loopback cannot show what reaches a network, so nothing here proves that no
//! relay or outside service is contacted.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iroh::endpoint::{presets, QuicTransportConfig, VarInt};
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayMode, TransportAddr};
use p2panda_core::{Signature, SigningKey, VerifyingKey};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tuna_assist::{
    BeginError, ClaimError, EndReason, Endpoints, Helper, Invitation, InvitationCode, Paired,
    PairingError, SigningRequest, MAX_MESSAGE_LEN, RUN_LIMIT,
};
use tuna_assisted::{
    pair, pair_session, Cause, FoundHost, HostError, HostEvent, HostList, IdentitySigner, Notice,
    PairingHost, RunError, Session, SessionEnd, SessionEvent, SignError, Subnet, Timing,
    MAX_FRAME_LEN, MAX_UNSTARTED, PAIRING_ALPN, SESSION_ALPN,
};

const LOOPBACK: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
const WAIT: Duration = Duration::from_secs(30);

/// A generated p2panda key. A stalled one never gives its signature.
struct Key {
    key: SigningKey,
    stalls: bool,
}

impl Key {
    fn new() -> Self {
        Self {
            key: SigningKey::generate(),
            stalls: false,
        }
    }

    fn stalled() -> Self {
        Self {
            stalls: true,
            ..Self::new()
        }
    }
}

impl IdentitySigner for Key {
    fn identity(&self) -> VerifyingKey {
        self.key.verifying_key()
    }

    async fn sign(&self, request: &SigningRequest) -> Result<Signature, SignError> {
        if self.stalls {
            std::future::pending::<()>().await;
        }
        Ok(self.key.sign(&request.signed_bytes(&self.identity())))
    }
}

struct Waiting {
    id: [u8; 16],
    code: String,
    identity: VerifyingKey,
    endpoint: PublicKey,
    socket: SocketAddr,
    events: mpsc::UnboundedReceiver<HostEvent>,
    outcome: JoinHandle<Result<Paired, HostError>>,
}

impl Waiting {
    async fn start() -> Self {
        let key = Key::new();
        let identity = key.identity();
        let mut invitation = Invitation::new(identity, Instant::now()).unwrap();
        let id = invitation.id();
        let code = invitation
            .code(Instant::now())
            .unwrap()
            .reveal()
            .to_string();
        let host = PairingHost::bind(invitation, key, Some(LOOPBACK))
            .await
            .unwrap();
        let endpoint = PublicKey::from_bytes(&host.endpoint_key()).unwrap();
        let socket = host.sockets()[0];
        let (send, events) = mpsc::unbounded_channel();
        let outcome = tokio::spawn(host.run(move |event| {
            let _ = send.send(event);
        }));
        Self {
            id,
            code,
            identity,
            endpoint,
            socket,
            events,
            outcome,
        }
    }

    fn addr(&self) -> EndpointAddr {
        EndpointAddr::from_parts(self.endpoint, [TransportAddr::Ip(self.socket)])
    }

    fn found(&self) -> FoundHost {
        let mut list = HostList::new(vec![Subnet::new(Ipv4Addr::LOCALHOST.into(), 8)]);
        list.add(self.id, &self.addr());
        list.hosts()[0].clone()
    }

    fn right(&self) -> InvitationCode {
        self.code.parse().unwrap()
    }

    fn wrong(&self) -> InvitationCode {
        let mut text = self.code.clone();
        let last = if text.pop() == Some('0') { '2' } else { '0' };
        text.push(last);
        text.parse().unwrap()
    }

    async fn helper(&self, code: InvitationCode, key: Key) -> Result<Paired, RunError> {
        pair(&self.found(), code, &key, Some(LOOPBACK)).await
    }

    fn spawn_helper(&self, key: Key) -> JoinHandle<Result<Paired, RunError>> {
        let (host, code) = (self.found(), self.right());
        tokio::spawn(async move { pair(&host, code, &key, Some(LOOPBACK)).await })
    }

    async fn event(&mut self) -> HostEvent {
        timeout(WAIT, self.events.recv()).await.unwrap().unwrap()
    }

    async fn started(&mut self) -> [u8; 32] {
        match self.event().await {
            HostEvent::Started { helper_endpoint } => helper_endpoint,
            other => panic!("no run started: {other:?}"),
        }
    }

    async fn outcome(self) -> Result<Paired, HostError> {
        timeout(WAIT, self.outcome).await.unwrap().unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_endpoints_pair_and_each_gets_the_others_identity_key() {
    let host = Waiting::start().await;
    let helper = Key::new();
    let helper_identity = helper.identity();
    let seen_by_helper = host.helper(host.right(), helper).await.unwrap();
    assert_eq!(seen_by_helper.peer(), host.identity);
    assert_eq!(host.outcome().await.unwrap().peer(), helper_identity);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_does_not_pair_and_spends_an_attempt() {
    let mut host = Waiting::start().await;
    for _ in 0..tuna_assist::MAX_ATTEMPTS {
        let error = host.helper(host.wrong(), Key::new()).await.unwrap_err();
        // Only the host learns why: the helper confirms first.
        assert_eq!(error, RunError::Pairing(PairingError::Refused));
        host.started().await;
        assert_eq!(
            host.event().await,
            HostEvent::Failed(RunError::Pairing(PairingError::WrongCode))
        );
    }
    assert_eq!(
        host.outcome().await.unwrap_err(),
        HostError::Ended(EndReason::TooManyWrongCodes)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_run_has_a_new_helper_endpoint_key_and_each_invitation_a_new_host_key() {
    let mut host = Waiting::start().await;
    let mut keys = Vec::new();
    for _ in 0..3 {
        host.helper(host.wrong(), Key::new()).await.unwrap_err();
        keys.push(host.started().await);
        host.event().await;
    }
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 3);
    assert_ne!(host.endpoint, Waiting::start().await.endpoint);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_run_times_out() {
    let mut host = Waiting::start().await;
    let began = Instant::now();
    let error = host.helper(host.right(), Key::stalled()).await.unwrap_err();
    assert_eq!(error, RunError::Pairing(PairingError::TimedOut));
    assert!(began.elapsed() >= RUN_LIMIT);
    host.started().await;
    // The helper may say it gave up a moment before the host's own limit.
    assert!(matches!(
        host.event().await,
        HostEvent::Failed(RunError::Pairing(
            PairingError::TimedOut | PairingError::Refused
        ))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_third_concurrent_run_is_refused() {
    let mut host = Waiting::start().await;
    let first = host.spawn_helper(Key::stalled());
    host.started().await;
    let second = host.spawn_helper(Key::stalled());
    host.started().await;
    let error = host.helper(host.right(), Key::new()).await.unwrap_err();
    assert_eq!(error, RunError::Pairing(PairingError::Refused));
    assert_eq!(
        host.event().await,
        HostEvent::Failed(RunError::Pairing(PairingError::Begin(BeginError::Busy)))
    );
    first.abort();
    second.abort();
}

/// An endpoint of its own, to send what our helper never would.
async fn stranger() -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .alpns(vec![PAIRING_ALPN.to_vec()])
        .clear_ip_transports()
        .bind_addr(LOOPBACK)
        .unwrap()
        .bind()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_message_is_refused_before_it_is_read() {
    let mut host = Waiting::start().await;
    let endpoint = stranger().await;
    let connection = endpoint.connect(host.addr(), PAIRING_ALPN).await.unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    // Only the length. The body never comes, so a host that waited for it
    // would time out instead.
    let length = u16::try_from(MAX_MESSAGE_LEN + 1).unwrap();
    send.write_all(&length.to_be_bytes()).await.unwrap();
    assert_eq!(
        host.event().await,
        HostEvent::Failed(RunError::Pairing(PairingError::TooLong))
    );
    let mut refusal = [0; 3];
    recv.read_exact(&mut refusal).await.unwrap();
    assert_eq!(refusal, [0, 1, 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn connections_that_send_nothing_are_capped_and_time_out() {
    let mut host = Waiting::start().await;
    let endpoint = stranger().await;
    let mut held = Vec::new();
    for _ in 0..MAX_UNSTARTED {
        held.push(endpoint.connect(host.addr(), PAIRING_ALPN).await.unwrap());
    }
    // Let the host take the last one before one more arrives.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let error = host.helper(host.right(), Key::new()).await.unwrap_err();
    assert!(matches!(error, RunError::Connection(_)), "{error:?}");
    for _ in 0..MAX_UNSTARTED {
        assert_eq!(
            host.event().await,
            HostEvent::Failed(RunError::Pairing(PairingError::TimedOut))
        );
    }
    // The places are free again, and no attempt was spent.
    host.helper(host.right(), Key::new()).await.unwrap();
}

/// Forwards what a client sends and drops every answer, as for a replayed
/// first flight: the handshake can never complete.
async fn one_way_to(server: SocketAddr) -> SocketAddr {
    let inward = UdpSocket::bind(LOOPBACK).await.unwrap();
    let outward = Arc::new(UdpSocket::bind(LOOPBACK).await.unwrap());
    let address = inward.local_addr().unwrap();
    tokio::spawn(async move {
        let mut packet = vec![0; 65536];
        while let Ok((length, _)) = inward.recv_from(&mut packet).await {
            let _ = outward.send_to(&packet[..length], server).await;
        }
    });
    address
}

/// Gets a session ticket from a server, then sends `message` to it as early
/// data over a path on which the handshake cannot complete.
async fn send_early(
    server: EndpointAddr,
    socket: SocketAddr,
    alpn: &[u8],
    message: &[u8],
) -> (Endpoint, impl Sized) {
    let endpoint = stranger().await;
    let first = endpoint.connect(server.clone(), alpn).await.unwrap();
    // The ticket follows the handshake.
    tokio::time::sleep(Duration::from_millis(500)).await;
    first.close(0u32.into(), b"");
    let proxied =
        EndpointAddr::from_parts(server.id, [TransportAddr::Ip(one_way_to(socket).await)]);
    let early = endpoint
        .connect_with_opts(proxied, alpn, Default::default())
        .await
        .unwrap()
        .into_0rtt()
        .expect("a ticket from the first connection");
    let (mut send, recv) = early.open_bi().await.unwrap();
    send.write_all(message).await.unwrap();
    (endpoint, (early, send, recv))
}

#[tokio::test(flavor = "multi_thread")]
async fn message_one_sent_as_early_data_is_not_read() {
    // A frame as the helper's first: a length, then message 1.
    let mut host = Waiting::start().await;
    let message = [[0, 65, 1].as_slice(), &host.id, &[7; 48]].concat();

    // The control: a server that does take early data reads these bytes over
    // the same kind of path, so they do arrive.
    let server = stranger().await;
    let (address, socket) = (server.addr().id, server.bound_sockets()[0]);
    let taken = tokio::spawn(async move {
        let first = server.accept().await.unwrap().await.unwrap();
        first.closed().await;
        let early = server.accept().await.unwrap().accept().unwrap().into_0rtt();
        let (_send, mut recv) = early.accept_bi().await.unwrap();
        let mut bytes = [0; 67];
        recv.read_exact(&mut bytes).await.unwrap();
        bytes
    });
    let addr = EndpointAddr::from_parts(address, [TransportAddr::Ip(socket)]);
    let _kept = send_early(addr, socket, PAIRING_ALPN, &message).await;
    assert_eq!(
        timeout(WAIT, taken).await.unwrap().unwrap().as_slice(),
        message
    );

    // Our host: the first connection sends nothing and is closed, and the
    // second never completes, so neither starts a run.
    let _kept = send_early(host.addr(), host.socket, PAIRING_ALPN, &message).await;
    for _ in 0..2 {
        match host.event().await {
            HostEvent::Failed(_) => {}
            other => panic!("early data was read: {other:?}"),
        }
    }
    host.helper(host.right(), Key::new()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_connection_keeps_its_place_while_the_refusal_is_delivered() {
    let mut host = Waiting::start().await;
    let endpoint = stranger().await;
    // A window of nothing: the refusal can be written but never delivered.
    let closed = QuicTransportConfig::builder()
        .stream_receive_window(VarInt::from_u32(0))
        .build();
    let mut held = Vec::new();
    for _ in 0..MAX_UNSTARTED {
        let options = iroh::endpoint::ConnectOptions::new().with_transport_config(closed.clone());
        let connection = endpoint
            .connect_with_opts(host.addr(), PAIRING_ALPN, options)
            .await
            .unwrap()
            .await
            .unwrap();
        let (mut send, recv) = connection.open_bi().await.unwrap();
        let length = u16::try_from(MAX_MESSAGE_LEN + 1).unwrap();
        send.write_all(&length.to_be_bytes()).await.unwrap();
        held.push((connection, send, recv));
    }
    // Every one is refused by now, and the host still holds them all open.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let error = host.helper(host.right(), Key::new()).await.unwrap_err();
    assert!(matches!(error, RunError::Connection(_)), "{error:?}");
    for _ in 0..MAX_UNSTARTED {
        assert_eq!(
            host.event().await,
            HostEvent::Failed(RunError::Pairing(PairingError::TooLong))
        );
    }
    host.helper(host.right(), Key::new()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_that_loses_gets_the_refusal() {
    let mut host = Waiting::start().await;
    let endpoint = stranger().await;
    let connection = endpoint.connect(host.addr(), PAIRING_ALPN).await.unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    let ends = Endpoints {
        own: *endpoint.id().as_bytes(),
        peer: *host.endpoint.as_bytes(),
    };
    let identity = Key::new().identity();
    let (_run, first) =
        Helper::start(host.right(), host.id, ends, identity, Instant::now()).unwrap();
    let length = u16::try_from(first.len()).unwrap().to_be_bytes();
    send.write_all(&[&length[..], &first].concat())
        .await
        .unwrap();
    // Message 2: the run is in progress, and the host waits for message 3.
    let mut second = [0; 50];
    recv.read_exact(&mut second).await.unwrap();
    host.started().await;

    let winner = host.spawn_helper(Key::new());
    let mut refusal = [0; 3];
    timeout(WAIT, recv.read_exact(&mut refusal))
        .await
        .unwrap()
        .expect("the refusal, not a connection that just closes");
    assert_eq!(refusal, [0, 1, 0]);
    winner.await.unwrap().unwrap();
    host.started().await;
    let claimed = PairingError::Claim(ClaimError::AlreadyClaimed);
    assert_eq!(
        host.event().await,
        HostEvent::Failed(RunError::Pairing(claimed))
    );
    host.outcome().await.unwrap();
}

/// A host that keeps the session, and how its run ends.
struct Hosting {
    host: Waiting,
    session: JoinHandle<Result<(Paired, Session), HostError>>,
}

impl Hosting {
    async fn start(timing: Timing) -> Self {
        let key = Key::new();
        let identity = key.identity();
        let mut invitation = Invitation::new(identity, Instant::now()).unwrap();
        let id = invitation.id();
        let code = invitation
            .code(Instant::now())
            .unwrap()
            .reveal()
            .to_string();
        let host = PairingHost::bind(invitation, key, Some(LOOPBACK))
            .await
            .unwrap();
        let endpoint = PublicKey::from_bytes(&host.endpoint_key()).unwrap();
        let socket = host.sockets()[0];
        let (send, events) = mpsc::unbounded_channel();
        let session = tokio::spawn(host.run_session(timing, move |event| {
            let _ = send.send(event);
        }));
        // The pairing side of the harness is not run.
        let outcome = tokio::spawn(std::future::pending());
        let host = Waiting {
            id,
            code,
            identity,
            endpoint,
            socket,
            events,
            outcome,
        };
        Self { host, session }
    }

    async fn join(&self, timing: Timing) -> Result<(Paired, Session), RunError> {
        let (found, code) = (self.host.found(), self.host.right());
        pair_session(&found, code, &Key::new(), Some(LOOPBACK), timing).await
    }
}

/// The two sessions of one pairing: the host's, then the helper's.
async fn sessions(host: Timing, helper: Timing) -> (Session, Session) {
    let hosting = Hosting::start(host).await;
    let (_, helper) = hosting.join(helper).await.unwrap();
    let (_, host) = timeout(WAIT, hosting.session)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    (host, helper)
}

async fn next(session: &mut Session) -> SessionEvent {
    timeout(WAIT, session.event()).await.unwrap()
}

async fn still_open(session: &mut Session) {
    let event = timeout(Duration::from_millis(100), session.event()).await;
    assert!(event.is_err(), "{event:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn both_sides_stay_connected_after_pairing_and_hear_each_other() {
    let (mut host, mut helper) = sessions(Timing::default(), Timing::default()).await;
    // Longer than the silence limit, so `alive` is flowing both ways.
    tokio::time::sleep(Duration::from_secs(3)).await;
    still_open(&mut host).await;
    still_open(&mut helper).await;
    assert!(host.send(Notice::Viewing));
    assert_eq!(next(&mut helper).await, SessionEvent::Viewing);
    assert!(helper.send(Notice::Keyframe));
    assert_eq!(next(&mut host).await, SessionEvent::Keyframe);
    assert!(!host.send(Notice::Keyframe));
    assert!(!helper.send(Notice::Viewing));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_frame_crosses_a_paired_session_intact() {
    let (mut host, mut helper) = sessions(Timing::default(), Timing::default()).await;
    assert!(helper.frame_sender().is_none());
    assert!(host.take_frames().is_none());
    let sender = host.frame_sender().unwrap();
    let mut receiver = helper.take_frames().unwrap();
    for size in [1, 64 * 1024, MAX_FRAME_LEN] {
        let frame: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        let slot = timeout(WAIT, async {
            loop {
                if let Some(slot) = sender.reserve() {
                    return slot;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        assert!(slot.await.expect("a place").send(frame.clone()));
        let got = timeout(WAIT, receiver.next()).await.expect("a frame");
        assert!(got == Some(frame), "the frame of {size} bytes changed");
    }
    still_open(&mut host).await;
    host.end();
    assert_eq!(timeout(WAIT, receiver.next()).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_end_or_a_dropped_session_reaches_the_other_side() {
    for drop_it in [false, true] {
        for host_ends in [false, true] {
            let (host, helper) = sessions(Timing::default(), Timing::default()).await;
            let (mut ending, mut other) = if host_ends {
                (host, helper)
            } else {
                (helper, host)
            };
            if drop_it {
                drop(ending);
            } else {
                ending.end();
                let here = SessionEvent::Ended(SessionEnd::Here(Cause::Stopped));
                assert_eq!(next(&mut ending).await, here);
                assert_eq!(next(&mut ending).await, here);
            }
            let there = SessionEvent::Ended(SessionEnd::There(Cause::Stopped));
            assert_eq!(next(&mut other).await, there);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_lifetime_ends_it_and_the_other_side_learns_why() {
    let short = Timing {
        lifetime: Duration::from_secs(1),
        ..Timing::default()
    };
    for host_is_short in [false, true] {
        let (host, helper) = if host_is_short {
            sessions(short, Timing::default()).await
        } else {
            sessions(Timing::default(), short).await
        };
        let (mut first, mut other) = if host_is_short {
            (host, helper)
        } else {
            (helper, host)
        };
        let here = SessionEvent::Ended(SessionEnd::Here(Cause::Lifetime));
        assert_eq!(next(&mut first).await, here);
        let there = SessionEvent::Ended(SessionEnd::There(Cause::Lifetime));
        assert_eq!(next(&mut other).await, there);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_side_that_hears_no_alive_says_so_to_the_other() {
    // The helper sends `alive` too seldom for the host.
    let seldom = Timing {
        alive: Duration::from_secs(20),
        ..Timing::default()
    };
    let (mut host, mut helper) = sessions(Timing::default(), seldom).await;
    let here = SessionEvent::Ended(SessionEnd::Here(Cause::Silence));
    assert_eq!(next(&mut host).await, here);
    let there = SessionEvent::Ended(SessionEnd::There(Cause::Silence));
    assert_eq!(next(&mut helper).await, there);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_helper_is_refused_while_the_session_lasts() {
    let hosting = Hosting::start(Timing::default()).await;
    let (_, mut first) = hosting.join(Timing::default()).await.unwrap();
    let error = hosting.join(Timing::default()).await.unwrap_err();
    assert!(matches!(error, RunError::Connection(_)), "{error:?}");
    let error = hosting.host.helper(hosting.host.right(), Key::new()).await;
    assert!(matches!(error, Err(RunError::Connection(_))), "{error:?}");
    still_open(&mut first).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_that_loses_a_session_gets_the_refusal() {
    let mut hosting = Hosting::start(Timing::default()).await;
    let endpoint = stranger().await;
    let connection = endpoint
        .connect(hosting.host.addr(), SESSION_ALPN)
        .await
        .unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    let ends = Endpoints {
        own: *endpoint.id().as_bytes(),
        peer: *hosting.host.endpoint.as_bytes(),
    };
    let identity = Key::new().identity();
    let (_run, first) = Helper::start(
        hosting.host.right(),
        hosting.host.id,
        ends,
        identity,
        Instant::now(),
    )
    .unwrap();
    let length = u16::try_from(first.len()).unwrap().to_be_bytes();
    send.write_all(&[&length[..], &first].concat())
        .await
        .unwrap();
    let mut second = [0; 50];
    recv.read_exact(&mut second).await.unwrap();
    hosting.host.started().await;

    let (_, mut winner) = hosting.join(Timing::default()).await.unwrap();
    let mut refusal = [0; 3];
    timeout(WAIT, recv.read_exact(&mut refusal))
        .await
        .unwrap()
        .expect("the refusal, not a connection that just closes");
    assert_eq!(refusal, [0, 1, 0]);
    still_open(&mut winner).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn message_one_sent_as_early_data_is_not_read_on_the_session_alpn() {
    let mut hosting = Hosting::start(Timing::default()).await;
    let message = [[0, 65, 1].as_slice(), &hosting.host.id, &[7; 48]].concat();
    let _kept = send_early(
        hosting.host.addr(),
        hosting.host.socket,
        SESSION_ALPN,
        &message,
    )
    .await;
    for _ in 0..2 {
        match hosting.host.event().await {
            HostEvent::Failed(_) => {}
            other => panic!("early data was read: {other:?}"),
        }
    }
    hosting.join(Timing::default()).await.unwrap();
}
