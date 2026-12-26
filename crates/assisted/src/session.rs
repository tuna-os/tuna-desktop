//! The connection of a pairing, kept open as a session (ADR 0028, step 1).
//!
//! Its bidirectional stream carries only control messages, each one byte in
//! pairing's framing: no input, clipboard or file. The host may also send
//! frames, on the one unidirectional stream (step 4a). Nothing in this module
//! captures anything.
//! `org.tunaos.Assist1` holds one for each pairing it makes (step 2).
//!
//! An ending is told to the peer as the code the connection is closed with, so
//! it needs no message of its own and a blocked stream cannot hold it up.
//!
//! A session given the local subnets of its endpoint ends when a path of the
//! connection has a remote address outside them. It sees the addresses iroh
//! reports ([`Connection::paths_stream`]): those paths had when they were
//! opened. A peer that moves an open path to another address (QUIC connection
//! migration, which only the host's side accepts) is **not** seen (ADR 0028,
//! "Threats").

use std::collections::VecDeque;
use std::future::pending;
use std::time::Duration;

use iroh::endpoint::{Connection, ConnectionError, RecvStream, SendStream, VarInt};
use iroh::{Endpoint, TransportAddr};
use n0_future::StreamExt;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{interval, sleep, sleep_until, timeout, Instant, MissedTickBehavior};
use tuna_assist::{PairingError, Role};

use crate::discovery::Subnet;
use crate::frames::{FrameReceiver, FrameSender, Frames};
use crate::wire::{self, RunError};

/// The ALPN of a pairing whose connection stays open.
pub const SESSION_ALPN: &[u8] = b"org.tunaos.assist.session/1";

/// A peer that sends more messages than this within one second ends the
/// session.
const MAX_PER_SECOND: usize = 20;
/// The "second" of that limit.
const FLOOD_WINDOW: Duration = Duration::from_secs(1);
/// How long an `end` or `ended` message is given to arrive before the
/// connection closes. The close says the same, so it need not.
const FAREWELL: Duration = Duration::from_millis(100);

const ALIVE: u8 = 1;
const VIEWING: u8 = 2;
const ENDED: u8 = 3;
const KEYFRAME: u8 = 4;
const END: u8 = 5;

/// A session's time limits. The default is ADR 0028's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How often `alive` is sent. Not zero.
    pub alive: Duration,
    /// The session ends after this long without the peer's `alive`.
    pub silence: Duration,
    /// The session ends this long after it started, on this side's monotonic
    /// clock.
    pub lifetime: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            alive: Duration::from_millis(500),
            silence: Duration::from_millis(1500),
            lifetime: Duration::from_secs(60 * 60),
        }
    }
}

/// What a session's user may tell the peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// From the host only.
    Viewing,
    /// From the helper only.
    Keyframe,
}

/// Why a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// A side said so, or dropped its session.
    Stopped,
    /// No `alive` for [`Timing::silence`].
    Silence,
    /// [`Timing::lifetime`] passed.
    Lifetime,
    /// An unknown, over-long or wrong-direction message.
    Protocol,
    /// Too many messages.
    Flood,
    /// The connection broke, and the peer gave no reason.
    Lost,
    /// A path of the connection left the local subnets.
    OffSubnet,
}

impl Cause {
    fn code(self) -> u32 {
        match self {
            Self::Lost => 0,
            Self::Stopped => 1,
            Self::Silence => 2,
            Self::Lifetime => 3,
            Self::Protocol => 4,
            Self::Flood => 5,
            Self::OffSubnet => 6,
        }
    }

    fn of(code: VarInt) -> Self {
        [
            Self::Stopped,
            Self::Silence,
            Self::Lifetime,
            Self::Protocol,
            Self::Flood,
            Self::OffSubnet,
        ]
        .into_iter()
        .find(|cause| code == VarInt::from_u32(cause.code()))
        .unwrap_or(Self::Lost)
    }
}

/// Which side ended a session, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    Here(Cause),
    /// The peer's own account of it.
    There(Cause),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEvent {
    /// The host says the helper is viewing.
    Viewing,
    /// The helper asks for a keyframe.
    Keyframe,
    /// The session is over. Every later event is this one again.
    Ended(SessionEnd),
}

/// A connection whose pairing is done, with its stream not finished.
pub(crate) struct Link {
    pub(crate) endpoint: Endpoint,
    pub(crate) connection: Connection,
    pub(crate) send: SendStream,
    pub(crate) recv: RecvStream,
}

/// One side of a live session. Dropping it ends the session.
///
/// The endpoint refuses every other connection for as long as it lasts.
#[derive(Debug)]
pub struct Session {
    role: Role,
    endpoint: Endpoint,
    connection: Connection,
    notices: mpsc::UnboundedSender<u8>,
    stop: watch::Sender<bool>,
    events: mpsc::UnboundedReceiver<SessionEvent>,
    /// The host's.
    frames_out: Option<FrameSender>,
    /// The helper's, until taken.
    frames_in: Option<FrameReceiver>,
    ended: Option<SessionEnd>,
    started: Instant,
    #[cfg(test)]
    local: Option<Vec<Subnet>>,
}

impl Session {
    /// `local` are the subnets the endpoint is bound on: a path outside them
    /// ends the session. With none, no path is checked.
    pub(crate) fn start(
        role: Role,
        link: Link,
        timing: Timing,
        local: Option<Vec<Subnet>>,
    ) -> Self {
        let (notices, queued) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let (report, events) = mpsc::unbounded_channel();
        let endpoint = link.endpoint.clone();
        let connection = link.connection.clone();
        #[cfg(test)]
        let checked_against = local.clone();
        // One frame waits: the channel's one place.
        let (give, take) = mpsc::channel(1);
        let (mut frames_out, mut frames_in) = (None, None);
        let frames = match role {
            Role::Host => {
                frames_out = Some(FrameSender {
                    queue: give,
                    stopped: stop.subscribe(),
                    connection: connection.clone(),
                });
                Frames::Out {
                    queued: take,
                    stream: None,
                }
            }
            Role::Helper => {
                // The endpoint allows none: only a session's helper takes one.
                connection.set_max_concurrent_uni_streams(VarInt::from_u32(1));
                frames_in = Some(FrameReceiver {
                    queue: take,
                    stopped: stop.subscribe(),
                    connection: connection.clone(),
                });
                Frames::In(give)
            }
        };
        let ends = Ends {
            queued,
            stopped,
            report,
        };
        tokio::spawn(drive(role, link, timing, local, ends, frames));
        Self {
            role,
            endpoint,
            connection,
            notices,
            stop,
            events,
            frames_out,
            frames_in,
            ended: None,
            started: Instant::now(),
            #[cfg(test)]
            local: checked_against,
        }
    }

    /// The subnets it was given to check its paths against.
    #[cfg(test)]
    pub(crate) fn local(&self) -> Option<&[Subnet]> {
        self.local.as_deref()
    }

    /// The next thing the peer says, or the end.
    pub async fn event(&mut self) -> SessionEvent {
        if let Some(end) = self.ended {
            return SessionEvent::Ended(end);
        }
        // The task reports the end before it goes, so `None` cannot come first.
        let event = self.events.recv().await;
        let event = event.unwrap_or(SessionEvent::Ended(SessionEnd::Here(Cause::Lost)));
        if let SessionEvent::Ended(end) = event {
            self.ended = Some(end);
        }
        event
    }

    /// Where the host's frames go. `None` on the helper's side.
    pub fn frame_sender(&self) -> Option<FrameSender> {
        self.frames_out.clone()
    }

    /// The host's frames. `None` on the host's side, and after the first call.
    pub fn take_frames(&mut self) -> Option<FrameReceiver> {
        self.frames_in.take()
    }

    /// Queues `notice`. False if this side may not send it, or the session is
    /// over. More than a few a second ends the session, as a flood.
    pub fn send(&self, notice: Notice) -> bool {
        let message = match (self.role, notice) {
            (Role::Host, Notice::Viewing) => VIEWING,
            (Role::Helper, Notice::Keyframe) => KEYFRAME,
            _ => return false,
        };
        self.notices.send(message).is_ok()
    }

    /// When it started: at the claim, or at the helper's receipt of it.
    pub(crate) fn started(&self) -> Instant {
        self.started
    }

    /// Returns once the session is over and its connection and endpoint are
    /// closed. It does not end it. Events not yet read are dropped.
    pub(crate) async fn closed(mut self) {
        // The task drops its sender last.
        while self.events.recv().await.is_some() {}
    }

    /// Ends the session. [`event`](Self::event) reports it.
    pub fn end(&self) {
        self.stop.send_replace(true);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Here, so that it does not wait for the task to run.
        if !self.endpoint.is_closed() {
            self.connection
                .close(VarInt::from_u32(Cause::Stopped.code()), b"");
        }
    }
}

/// The task's ends of its `Session`'s channels.
struct Ends {
    /// The notices to send.
    queued: mpsc::UnboundedReceiver<u8>,
    stopped: watch::Receiver<bool>,
    report: mpsc::UnboundedSender<SessionEvent>,
}

/// Runs a session to its end, then closes the connection and the endpoint.
async fn drive(
    role: Role,
    link: Link,
    timing: Timing,
    local: Option<Vec<Subnet>>,
    ends: Ends,
    mut frames: Frames,
) {
    let Ends {
        mut queued,
        mut stopped,
        report,
    } = ends;
    let Link {
        endpoint,
        connection,
        mut send,
        mut recv,
    } = link;
    let (heard, last_alive) = watch::channel(Instant::now());
    // Nothing is written until the paths have been looked at once.
    let (checked, check) = oneshot::channel();
    // And no frame until the control writer has seen that.
    let (go, ready) = oneshot::channel();
    let end = tokio::select! {
        biased;
        closed = connection.closed() => closed_by(closed),
        // Also if the `Session` is gone: it has closed the connection.
        _ = stopped.wait_for(|stop| *stop) => SessionEnd::Here(Cause::Stopped),
        () = sleep(timing.lifetime) => SessionEnd::Here(Cause::Lifetime),
        () = silence(last_alive, timing.silence) => SessionEnd::Here(Cause::Silence),
        () = leaves(&connection, local.as_deref(), checked) => SessionEnd::Here(Cause::OffSubnet),
        cause = read(role, &mut recv, &heard, &report) => match connection.close_reason() {
            // The stream broke because the connection did.
            Some(closed) => closed_by(closed),
            None => cause,
        },
        // A write that blocks holds up only this branch.
        () = async {
            match check.await {
                Ok(()) => {
                    let _ = go.send(());
                    write(&mut send, &mut queued, timing.alive).await
                }
                Err(_) => pending().await,
            }
        } => match connection.close_reason() {
            Some(closed) => closed_by(closed),
            None => SessionEnd::Here(Cause::Lost),
        },
        end = frames_once_checked(&mut frames, &connection, ready) => match connection.close_reason() {
            Some(closed) => closed_by(closed),
            None => end,
        },
        // It never finishes before the endpoint closes.
        () = refuse_others(&endpoint) => SessionEnd::Here(Cause::Lost),
    };
    let code = match end {
        SessionEnd::Here(cause) | SessionEnd::There(cause) => VarInt::from_u32(cause.code()),
    };
    // Before the farewell, so that no more of a frame leaves during it.
    frames.reset(match end {
        SessionEnd::Here(cause) | SessionEnd::There(cause) => cause.code(),
    });
    // A side that stops says so first. Any other ending closes before it is
    // reported, so that a caller who then drops the `Session` cannot close it
    // with another reason.
    if end == SessionEnd::Here(Cause::Stopped) {
        let _ = report.send(SessionEvent::Ended(end));
        let last = match role {
            Role::Host => ENDED,
            Role::Helper => END,
        };
        let _ = timeout(FAREWELL, farewell(&connection, &mut send, last)).await;
        connection.close(code, b"");
    } else {
        connection.close(code, b"");
        let _ = report.send(SessionEvent::Ended(end));
    }
    endpoint.close().await;
}

/// Runs the frame stream once `checked` says the path check has passed, and
/// never if its sender is dropped first.
async fn frames_once_checked(
    frames: &mut Frames,
    connection: &Connection,
    checked: oneshot::Receiver<()>,
) -> SessionEnd {
    match checked.await {
        Ok(()) => frames.run(connection).await,
        Err(_) => pending().await,
    }
}

/// Whether a path to `remote` stays on one of the `local` subnets. A relay
/// or any other kind of address does not.
fn on_local(remote: &TransportAddr, local: &[Subnet]) -> bool {
    match remote {
        TransportAddr::Ip(address) => {
            let ip = address.ip().to_canonical();
            local.iter().any(|subnet| subnet.contains(ip))
        }
        _ => false,
    }
}

/// Returns once any open path, selected or not, is outside `local`. Says on
/// `checked` when there is first a path and none is. It never returns with no
/// subnets to check against.
async fn leaves(connection: &Connection, local: Option<&[Subnet]>, checked: oneshot::Sender<()>) {
    let Some(local) = local else {
        let _ = checked.send(());
        return pending().await;
    };
    let mut checked = Some(checked);
    // A snapshot now, then one at each path opened, closed or selected.
    let mut changes = connection.paths_stream();
    while let Some(paths) = changes.next().await {
        if paths
            .iter()
            .any(|path| !on_local(path.remote_addr(), local))
        {
            return;
        }
        if !paths.is_empty() {
            if let Some(checked) = checked.take() {
                let _ = checked.send(());
            }
        }
    }
    // The connection closed: another branch says why.
    pending().await
}

fn closed_by(error: ConnectionError) -> SessionEnd {
    match error {
        ConnectionError::ApplicationClosed(close) => SessionEnd::There(Cause::of(close.error_code)),
        // Only dropping the `Session` closes it under the task.
        ConnectionError::LocallyClosed => SessionEnd::Here(Cause::Stopped),
        _ => SessionEnd::Here(Cause::Lost),
    }
}

/// Returns once the peer's last `alive` is `limit` old.
async fn silence(last_alive: watch::Receiver<Instant>, limit: Duration) {
    loop {
        let due = *last_alive.borrow() + limit;
        if Instant::now() >= due {
            return;
        }
        sleep_until(due).await;
    }
}

/// Reads the peer's messages until one, or the stream, ends the session.
async fn read(
    role: Role,
    recv: &mut RecvStream,
    heard: &watch::Sender<Instant>,
    report: &mpsc::UnboundedSender<SessionEvent>,
) -> SessionEnd {
    let mut recent = VecDeque::with_capacity(MAX_PER_SECOND);
    loop {
        // Refuses one over 1 KiB from its length, before allocating for it.
        let message = match wire::read(recv).await {
            Ok(message) => message,
            Err(RunError::Pairing(PairingError::TooLong)) => {
                return SessionEnd::Here(Cause::Protocol)
            }
            Err(_) => return SessionEnd::Here(Cause::Lost),
        };
        let now = Instant::now();
        if recent.len() == MAX_PER_SECOND
            && recent
                .pop_front()
                .is_some_and(|first| now - first < FLOOD_WINDOW)
        {
            return SessionEnd::Here(Cause::Flood);
        }
        recent.push_back(now);
        let event = match (role, message.as_slice()) {
            (_, [ALIVE]) => {
                heard.send_replace(now);
                continue;
            }
            (Role::Host, [KEYFRAME]) => SessionEvent::Keyframe,
            (Role::Helper, [VIEWING]) => SessionEvent::Viewing,
            (Role::Host, [END]) | (Role::Helper, [ENDED]) => {
                return SessionEnd::There(Cause::Stopped)
            }
            _ => return SessionEnd::Here(Cause::Protocol),
        };
        let _ = report.send(event);
    }
}

/// Sends `alive` and what is queued, until the stream breaks.
async fn write(send: &mut SendStream, queued: &mut mpsc::UnboundedReceiver<u8>, every: Duration) {
    let mut alive = interval(every);
    alive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let message = tokio::select! {
            _ = alive.tick() => ALIVE,
            Some(message) = queued.recv() => message,
        };
        if wire::write(send, &[message]).await.is_err() {
            return;
        }
    }
}

async fn farewell(connection: &Connection, send: &mut SendStream, message: u8) {
    if wire::write(send, &[message]).await.is_ok() && send.finish().is_ok() {
        tokio::select! {
            _ = send.stopped() => {}
            _ = connection.closed() => {}
        }
    }
}

async fn refuse_others(endpoint: &Endpoint) {
    while let Some(incoming) = endpoint.accept().await {
        incoming.refuse();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::net::{Ipv4Addr, SocketAddr};

    use iroh::endpoint::{ConnectOptions, QuicTransportConfig, VarInt};
    use iroh::EndpointAddr;
    use tokio::net::UdpSocket;
    use tokio::time::timeout;

    use tuna_assist::MAX_MESSAGE_LEN;

    use super::*;
    use crate::frames::MAX_FRAME_LEN;

    const WAIT: Duration = Duration::from_secs(10);
    const QUICK: Timing = Timing {
        alive: Duration::from_millis(100),
        silence: Duration::from_millis(600),
        lifetime: Duration::from_secs(30),
    };

    /// A peer that sends whatever a test tells it to.
    pub(crate) struct Peer {
        _endpoint: Endpoint,
        pub(crate) connection: Connection,
        send: SendStream,
        _recv: RecvStream,
    }

    impl Peer {
        async fn frame(&mut self, message: &[u8]) {
            wire::write(&mut self.send, message).await.unwrap();
        }
    }

    /// A session of `role` with such a peer, which reads no more than `window`
    /// bytes.
    pub(crate) async fn linked(role: Role, timing: Timing, window: u32) -> (Session, Peer) {
        linked_on(role, timing, window, None).await
    }

    /// [`linked`], the session checking its paths against `local`.
    async fn linked_on(
        role: Role,
        timing: Timing,
        window: u32,
        local: Option<Vec<Subnet>>,
    ) -> (Session, Peer) {
        let loopback = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let server = wire::endpoint(Some(loopback), vec![SESSION_ALPN.to_vec()])
            .await
            .unwrap();
        let client = wire::endpoint(Some(loopback), Vec::new()).await.unwrap();
        let address =
            EndpointAddr::from_parts(server.id(), [TransportAddr::Ip(server.bound_sockets()[0])]);
        let transport = QuicTransportConfig::builder()
            .stream_receive_window(VarInt::from_u32(window))
            .build();
        let options = ConnectOptions::new().with_transport_config(transport);
        let dial = async {
            let connection = client
                .connect_with_opts(address, SESSION_ALPN, options)
                .await
                .unwrap()
                .await
                .unwrap();
            let (mut send, recv) = connection.open_bi().await.unwrap();
            wire::write(&mut send, &[ALIVE]).await.unwrap();
            (connection, send, recv)
        };
        let accept = async {
            let connection = server.accept().await.unwrap().await.unwrap();
            let (send, mut recv) = connection.accept_bi().await.unwrap();
            wire::read(&mut recv).await.unwrap();
            (connection, send, recv)
        };
        let ((connection, send, recv), accepted) = tokio::join!(dial, accept);
        let session = Session::start(
            role,
            Link {
                endpoint: server,
                connection: accepted.0,
                send: accepted.1,
                recv: accepted.2,
            },
            timing,
            local,
        );
        let peer = Peer {
            _endpoint: client,
            connection,
            send,
            _recv: recv,
        };
        (session, peer)
    }

    async fn ended(session: &mut Session) -> SessionEnd {
        timeout(WAIT, async {
            loop {
                if let SessionEvent::Ended(end) = session.event().await {
                    return end;
                }
            }
        })
        .await
        .expect("the session to end")
    }

    /// The connection and the endpoint close, and the peer is told `cause`.
    async fn closes(session: &Session, peer: &Peer, cause: Cause) {
        let told = timeout(WAIT, async {
            let closed = peer.connection.closed().await;
            session.endpoint.closed().await;
            closed
        })
        .await
        .expect("the connection and the endpoint to close");
        assert_eq!(closed_by(told), SessionEnd::There(cause));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_shipped_timing_is_the_adrs() {
        let timing = Timing::default();
        assert_eq!(timing.alive, Duration::from_millis(500));
        assert_eq!(timing.silence, Duration::from_millis(1500));
        assert_eq!(timing.lifetime, Duration::from_secs(60 * 60));
        // And the rate limit.
        assert_eq!(MAX_PER_SECOND, 20);
        assert_eq!(FLOOD_WINDOW, Duration::from_secs(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn silence_ends_it_within_two_seconds_and_other_messages_do_not_put_it_off() {
        let began = Instant::now();
        let (mut session, mut peer) = linked(Role::Host, Timing::default(), 1 << 16).await;
        let chatter = tokio::spawn(async move {
            loop {
                if wire::write(&mut peer.send, &[KEYFRAME]).await.is_err() {
                    return peer;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Silence));
        assert!(began.elapsed() < Duration::from_secs(2));
        closes(&session, &chatter.await.unwrap(), Cause::Silence).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unknown_over_long_or_wrong_direction_message_ends_it() {
        let over_long = u16::try_from(MAX_MESSAGE_LEN + 1).unwrap().to_be_bytes();
        // Each as it is on the wire: the over-long one is only its length.
        let cases: [(Role, &[u8]); 6] = [
            (Role::Host, &[0, 1, 99]),
            (Role::Host, &[0, 2, ALIVE, ALIVE]),
            (Role::Host, &[0, 1, VIEWING]),
            (Role::Host, &[0, 1, ENDED]),
            (Role::Helper, &[0, 1, KEYFRAME]),
            (Role::Host, &over_long),
        ];
        for (role, bytes) in cases {
            let (mut session, mut peer) = linked(role, Timing::default(), 1 << 16).await;
            peer.send.write_all(bytes).await.unwrap();
            let end = ended(&mut session).await;
            assert_eq!(end, SessionEnd::Here(Cause::Protocol), "{bytes:?}");
            closes(&session, &peer, Cause::Protocol).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn more_than_twenty_messages_in_a_second_end_it() {
        let (mut session, mut peer) = linked(Role::Host, QUICK, 1 << 16).await;
        for _ in 0..20 {
            peer.frame(&[KEYFRAME]).await;
        }
        for _ in 0..20 {
            let event = timeout(WAIT, session.event()).await.unwrap();
            assert_eq!(event, SessionEvent::Keyframe);
        }
        peer.frame(&[KEYFRAME]).await;
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Flood));
        closes(&session, &peer, Cause::Flood).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_blocked_write_delays_neither_silence_nor_the_end() {
        // The peer takes nothing, so the first `alive` never leaves.
        let (mut session, peer) = linked(Role::Host, QUICK, 0).await;
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Silence));
        closes(&session, &peer, Cause::Silence).await;

        let (mut session, peer) = linked(Role::Host, Timing::default(), 0).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let began = Instant::now();
        session.end();
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Stopped));
        assert!(began.elapsed() < Duration::from_millis(500));
        closes(&session, &peer, Cause::Stopped).await;
    }

    fn only(last: u8) -> Vec<Subnet> {
        vec![Subnet::new(Ipv4Addr::new(127, 0, 0, last).into(), 32)]
    }

    #[test]
    fn only_an_ip_address_on_a_local_subnet_is_local() {
        let local = [
            Subnet::new(Ipv4Addr::new(192, 168, 1, 2).into(), 24),
            Subnet::new("fd00::2".parse().unwrap(), 64),
        ];
        let ip = |text: &str| TransportAddr::Ip(text.parse().unwrap());
        for near in ["192.168.1.9:1", "[fd00::9]:1", "[::ffff:192.168.1.9]:1"] {
            assert!(on_local(&ip(near), &local), "{near}");
        }
        for far in [
            "192.168.2.9:1",
            "192.168.1.255:1",
            "203.0.113.9:1",
            "127.0.0.1:1",
            "[fd01::9]:1",
        ] {
            assert!(!on_local(&ip(far), &local), "{far}");
        }
        assert!(!on_local(&ip("192.168.1.9:1"), &[]));
        let relay = TransportAddr::Relay("https://relay.example.org".parse().unwrap());
        assert!(!on_local(&relay, &local));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_path_outside_the_local_subnets_ends_it() {
        // The peer is on 127.0.0.1.
        let (mut session, peer) =
            linked_on(Role::Host, Timing::default(), 1 << 16, Some(only(2))).await;
        assert_eq!(
            ended(&mut session).await,
            SessionEnd::Here(Cause::OffSubnet)
        );
        closes(&session, &peer, Cause::OffSubnet).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_path_on_a_local_subnet_keeps_it() {
        let (session, mut peer) = linked_on(Role::Host, QUICK, 1 << 16, Some(only(1))).await;
        // It writes only once its paths have been looked at.
        let mut heard = peer._recv;
        let message = timeout(WAIT, wire::read(&mut heard)).await.unwrap();
        assert_eq!(message.unwrap(), [ALIVE]);
        wire::write(&mut peer.send, &[ALIVE]).await.unwrap();
        assert!(session.connection.close_reason().is_none());
    }

    const FORWARD_DELAY: Duration = Duration::from_millis(20);

    /// Datagrams from a client to `server`, sent on from a socket that
    /// `moved` switches from 127.0.0.1 to 127.0.0.2.
    async fn forwarder(
        server: SocketAddr,
        moved: watch::Receiver<bool>,
    ) -> (SocketAddr, mpsc::UnboundedReceiver<()>) {
        let front = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let near = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let far = UdpSocket::bind((Ipv4Addr::new(127, 0, 0, 2), 0))
            .await
            .unwrap();
        let address = front.local_addr().unwrap();
        let (reached, far_heard) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut client = None;
            let (mut a, mut b, mut c) = ([0; 2048], [0; 2048], [0; 2048]);
            loop {
                tokio::select! {
                    Ok((n, from)) = front.recv_from(&mut a) => {
                        client = Some(from);
                        let out = if *moved.borrow() { &far } else { &near };
                        // Slower than any direct path, as on a busy machine,
                        // so iroh would take one if there were one to take.
                        sleep(FORWARD_DELAY).await;
                        let _ = out.send_to(&a[..n], server).await;
                    }
                    Ok((n, _)) = near.recv_from(&mut b) => if let Some(to) = client {
                        let _ = front.send_to(&b[..n], to).await;
                    },
                    Ok((n, _)) = far.recv_from(&mut c) => if let Some(to) = client {
                        let _ = reached.send(());
                        let _ = front.send_to(&c[..n], to).await;
                    },
                }
            }
        });
        (address, far_heard)
    }

    /// The limit of the path check, as ADR 0028 states it: iroh 1.7.0 keeps
    /// the address a path was opened with. If this fails after an update of
    /// iroh or noq, the check may now see a migration: update the ADR.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_migrated_path_is_not_seen_by_the_path_check() {
        // Neither end can start a datagram to the other: each sends one only
        // within its own /32, or in answer to one. So the only path is through
        // the forwarder. Otherwise iroh's NAT traversal opens a direct one, and
        // the forwarder is left unused.
        let apart = [Subnet::new(Ipv4Addr::new(127, 0, 0, 3).into(), 32)];
        let server = wire::endpoint_on(&apart, vec![SESSION_ALPN.to_vec()])
            .await
            .unwrap();
        let client = wire::endpoint_on(&only(1), Vec::new()).await.unwrap();
        let (move_it, moved) = watch::channel(false);
        let (front, mut far_heard) = forwarder(server.bound_sockets()[0], moved).await;
        let address = EndpointAddr::from_parts(server.id(), [TransportAddr::Ip(front)]);
        let dial = async {
            let connection = client.connect(address, SESSION_ALPN).await.unwrap();
            let (mut send, recv) = connection.open_bi().await.unwrap();
            wire::write(&mut send, &[ALIVE]).await.unwrap();
            (connection, send, recv)
        };
        let accept = async {
            let connection = server.accept().await.unwrap().await.unwrap();
            let (send, mut recv) = connection.accept_bi().await.unwrap();
            wire::read(&mut recv).await.unwrap();
            (connection, send, recv)
        };
        let ((connection, send, recv), accepted) = tokio::join!(dial, accept);
        let host = Link {
            endpoint: server,
            connection: accepted.0,
            send: accepted.1,
            recv: accepted.2,
        };
        // A busy machine must not end these sessions. Silence outlasts any one
        // wait and the lifetime all of them together. `alive` is as slow as
        // shipped: delayed messages arrive together, and 100 ms apart, those
        // of two seconds are a flood.
        let patient = Timing {
            alive: Timing::default().alive,
            silence: WAIT * 2,
            lifetime: WAIT * 6,
        };
        let mut host = Session::start(Role::Host, host, patient, Some(only(1)));
        let helper = Link {
            endpoint: client,
            connection,
            send,
            recv,
        };
        let mut helper = Session::start(Role::Helper, helper, patient, None);
        // Both sessions run, and hear each other through the forwarder.
        assert!(helper.send(Notice::Keyframe));
        let heard = timeout(WAIT, host.event()).await.unwrap();
        assert_eq!(heard, SessionEvent::Keyframe);
        assert!(host.send(Notice::Viewing));
        let heard = timeout(WAIT, helper.event()).await.unwrap();
        assert_eq!(heard, SessionEvent::Viewing);

        move_it.send_replace(true);
        // The host now answers 127.0.0.2, outside its one subnet.
        timeout(WAIT, far_heard.recv()).await.unwrap().unwrap();
        for session in [&mut host, &mut helper] {
            let early = timeout(Duration::from_secs(2), session.event()).await;
            assert!(
                early.is_err(),
                "the path check saw the migration: {early:?}"
            );
        }
        // Waited for, not counted: a busy machine sends fewer in those 4 s.
        timeout(WAIT, async {
            for _ in 0..4 {
                far_heard.recv().await.unwrap();
            }
        })
        .await
        .expect("traffic still goes to the new address");
        let paths = helper.connection.paths();
        assert!(
            paths
                .iter()
                .all(|path| *path.remote_addr() == TransportAddr::Ip(front)),
            "a path goes around the forwarder: {paths:?}"
        );
    }

    /// A frame as it is on the wire.
    fn on_wire(frame: &[u8]) -> Vec<u8> {
        [&(frame.len() as u32).to_be_bytes()[..], frame].concat()
    }

    /// Queues `frame` once there is a place for it.
    async fn give(frames: &FrameSender, frame: Vec<u8>) {
        timeout(WAIT, async {
            loop {
                if let Some(slot) = frames.reserve() {
                    assert!(slot.send(frame));
                    return;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a place for the frame");
    }

    /// Reads the peer's control messages until `wanted`.
    async fn hears(recv: &mut RecvStream, wanted: u8) {
        timeout(WAIT, async {
            while wire::read(recv).await.unwrap() != [wanted] {}
        })
        .await
        .expect("the control message");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hosts_frame_arrives_intact_beside_the_control_messages() {
        let (session, mut peer) = linked(Role::Host, QUICK, 1 << 16).await;
        peer.connection
            .set_max_concurrent_uni_streams(VarInt::from_u32(1));
        let frames = session.frame_sender().unwrap();
        // Far over the send window and the peer's stream window.
        let frame: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
        give(&frames, frame.clone()).await;
        let mut video = timeout(WAIT, peer.connection.accept_uni())
            .await
            .unwrap()
            .unwrap();
        let mut got = vec![0; frame.len() + 4];
        {
            let read = video.read_exact(&mut got);
            tokio::pin!(read);
            let mut every = tokio::time::interval(QUICK.alive);
            loop {
                tokio::select! {
                    done = &mut read => break done.unwrap(),
                    _ = every.tick() => peer.frame(&[ALIVE]).await,
                }
            }
        }
        assert!(got == on_wire(&frame), "the frame changed on the way");
        assert!(session.connection.close_reason().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_frame_stream_opens_before_the_path_check_has_passed() {
        let patient = Timing {
            silence: WAIT * 3,
            ..Timing::default()
        };
        for passes in [true, false] {
            // The session is given no frame, so only the one here opens a stream.
            let (session, peer) = linked(Role::Host, patient, 1 << 16).await;
            peer.connection
                .set_max_concurrent_uni_streams(VarInt::from_u32(1));
            let (give, queued) = mpsc::channel(1);
            give.try_send(b"one".to_vec()).unwrap();
            let (checked, check) = oneshot::channel();
            let connection = session.connection.clone();
            let sending = tokio::spawn(async move {
                let mut frames = Frames::Out {
                    queued,
                    stream: None,
                };
                frames_once_checked(&mut frames, &connection, check).await
            });
            let early = timeout(Duration::from_millis(500), peer.connection.accept_uni()).await;
            assert!(early.is_err(), "a stream opened before the check");
            if passes {
                checked.send(()).unwrap();
                let mut video = timeout(WAIT, peer.connection.accept_uni())
                    .await
                    .unwrap()
                    .unwrap();
                let mut got = [0; 7];
                timeout(WAIT, video.read_exact(&mut got))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(got[..], on_wire(b"one"));
            } else {
                drop(checked);
                let late = timeout(Duration::from_millis(500), peer.connection.accept_uni()).await;
                assert!(late.is_err(), "a stream opened without the check");
            }
            sending.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_frame_over_the_limit_is_not_queued() {
        let (session, _peer) = linked(Role::Host, Timing::default(), 1 << 16).await;
        assert!(session.frame_sender().is_some());
        let frames = session.frame_sender().unwrap();
        assert!(!frames.reserve().unwrap().send(vec![0; MAX_FRAME_LEN + 1]));
        assert!(frames.reserve().unwrap().send(vec![0; MAX_FRAME_LEN]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_helper_receives_a_frame_of_the_limit_and_an_over_long_one_ends_it() {
        let (mut session, mut peer) = linked(Role::Helper, Timing::default(), 1 << 16).await;
        assert!(session.frame_sender().is_none());
        let mut frames = session.take_frames().unwrap();
        assert!(session.take_frames().is_none());
        let mut video = timeout(WAIT, peer.connection.open_uni())
            .await
            .unwrap()
            .unwrap();
        let largest = vec![7; MAX_FRAME_LEN];
        let bytes = on_wire(&largest);
        // Only the length of the next one is ever sent.
        let over_long = (MAX_FRAME_LEN as u32 + 1).to_be_bytes();
        let sending = tokio::spawn(async move {
            video.write_all(&bytes).await.unwrap();
            video
        });
        let mut every = tokio::time::interval(Duration::from_millis(200));
        let next = frames.next();
        tokio::pin!(next);
        let got = loop {
            tokio::select! {
                got = &mut next => break got,
                _ = every.tick() => peer.frame(&[ALIVE]).await,
            }
        };
        assert!(got == Some(largest), "the frame changed on the way");
        let mut video = sending.await.unwrap();
        video.write_all(&over_long).await.unwrap();
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Protocol));
        closes(&session, &peer, Cause::Protocol).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stalled_receiver_does_not_grow_the_queue() {
        // The peer takes no more of the frame stream than its window.
        let (mut session, mut peer) = linked(Role::Host, QUICK, 1 << 16).await;
        peer.connection
            .set_max_concurrent_uni_streams(VarInt::from_u32(1));
        let frames = session.frame_sender().unwrap();
        let mut accepted = 0;
        for turn in 0..400 {
            if let Some(slot) = frames.reserve() {
                assert!(slot.send(vec![0; 16 * 1024]));
                accepted += 1;
            }
            if turn % 20 == 0 {
                peer.frame(&[ALIVE]).await;
            }
            sleep(Duration::from_millis(5)).await;
        }
        // Three fill the peer's window, one is being written and one waits.
        assert!((4..=6).contains(&accepted), "{accepted} frames were taken");
        assert!(frames.reserve().is_none());
        // Control messages still pass both ways.
        assert!(session.send(Notice::Viewing));
        hears(&mut peer._recv, VIEWING).await;
        peer.frame(&[KEYFRAME]).await;
        let event = timeout(WAIT, session.event()).await.unwrap();
        assert_eq!(event, SessionEvent::Keyframe);
        session.end();
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Stopped));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_link_that_stops_answering_holds_up_the_source_at_the_send_window() {
        // As in the migration test: the only path is through the relay. A
        // direct one would not be cut.
        let apart = [Subnet::new(Ipv4Addr::new(127, 0, 0, 3).into(), 32)];
        let server = wire::endpoint_on(&apart, vec![SESSION_ALPN.to_vec()])
            .await
            .unwrap();
        let client = wire::endpoint_on(&only(1), Vec::new()).await.unwrap();
        let (cut, is_cut) = watch::channel(false);
        let front = relay(server.bound_sockets()[0], is_cut).await;
        let address = EndpointAddr::from_parts(server.id(), [TransportAddr::Ip(front)]);
        // The peer would take far more than any queue should hold.
        let transport = QuicTransportConfig::builder()
            .stream_receive_window(VarInt::from_u32(32 << 20))
            .build();
        let options = ConnectOptions::new().with_transport_config(transport);
        let dial = async {
            let connection = client
                .connect_with_opts(address, SESSION_ALPN, options)
                .await
                .unwrap()
                .await
                .unwrap();
            connection.set_max_concurrent_uni_streams(VarInt::from_u32(1));
            let (mut send, recv) = connection.open_bi().await.unwrap();
            wire::write(&mut send, &[ALIVE]).await.unwrap();
            (connection, send, recv)
        };
        let accept = async {
            let connection = server.accept().await.unwrap().await.unwrap();
            let (send, mut recv) = connection.accept_bi().await.unwrap();
            wire::read(&mut recv).await.unwrap();
            (connection, send, recv)
        };
        let (_peer, accepted) = tokio::join!(dial, accept);
        let link = Link {
            endpoint: server,
            connection: accepted.0,
            send: accepted.1,
            recv: accepted.2,
        };
        let patient = Timing {
            silence: WAIT * 3,
            ..Timing::default()
        };
        let session = Session::start(Role::Host, link, patient, None);
        let frames = session.frame_sender().unwrap();
        // The stream is up before the link is cut.
        give(&frames, vec![0; 1024]).await;
        sleep(Duration::from_millis(200)).await;
        cut.send_replace(true);
        let mut taken = 0;
        for _ in 0..200 {
            if let Some(slot) = frames.reserve() {
                assert!(slot.send(vec![0; 16 * 1024]));
                taken += 1;
            }
            sleep(Duration::from_millis(5)).await;
        }
        // At most the send window, one being written and one waiting.
        assert!((1..=7).contains(&taken), "{taken} frames were taken");
    }

    /// Datagrams between a client and `server`, until `cut`.
    async fn relay(server: SocketAddr, cut: watch::Receiver<bool>) -> SocketAddr {
        let front = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let back = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = front.local_addr().unwrap();
        tokio::spawn(async move {
            let mut client = None;
            let (mut a, mut b) = ([0; 65536], [0; 65536]);
            loop {
                tokio::select! {
                    Ok((n, from)) = front.recv_from(&mut a) => {
                        client = Some(from);
                        if !*cut.borrow() {
                            let _ = back.send_to(&a[..n], server).await;
                        }
                    }
                    Ok((n, _)) = back.recv_from(&mut b) => if let Some(to) = client {
                        if !*cut.borrow() {
                            let _ = front.send_to(&b[..n], to).await;
                        }
                    },
                }
            }
        });
        address
    }

    /// What makes a session end, in a test.
    #[derive(Debug, Clone, Copy)]
    enum Ending {
        End,
        Drop,
        Farewell,
        Silence,
        Lifetime,
        Protocol,
    }

    const ENDINGS: [Ending; 6] = [
        Ending::End,
        Ending::Drop,
        Ending::Farewell,
        Ending::Silence,
        Ending::Lifetime,
        Ending::Protocol,
    ];

    impl Ending {
        fn timing(self) -> Timing {
            let long = Duration::from_secs(30);
            let short = Duration::from_millis(600);
            Timing {
                alive: Duration::from_millis(100),
                silence: if matches!(self, Self::Silence) {
                    short
                } else {
                    long
                },
                lifetime: if matches!(self, Self::Lifetime) {
                    short
                } else {
                    long
                },
            }
        }

        /// Ends `session`, or has `peer` do so, and waits until it is over.
        /// `None` if the session was dropped.
        async fn happens(self, mut session: Session, peer: &mut Peer) -> Option<Session> {
            match self {
                Self::End => session.end(),
                Self::Drop => return None,
                Self::Farewell => {
                    let message = match session.role {
                        Role::Host => END,
                        Role::Helper => ENDED,
                    };
                    peer.frame(&[message]).await;
                }
                Self::Protocol => peer.frame(&[99]).await,
                Self::Silence | Self::Lifetime => {}
            }
            ended(&mut session).await;
            Some(session)
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_ending_drains_the_frame_stream() {
        for ending in ENDINGS {
            let (session, mut peer) = linked(Role::Host, ending.timing(), 1 << 16).await;
            peer.connection
                .set_max_concurrent_uni_streams(VarInt::from_u32(1));
            let frames = session.frame_sender().unwrap();
            // Most of it is still unsent when the session ends.
            give(&frames, vec![0; 1 << 20]).await;
            let mut video = timeout(WAIT, peer.connection.accept_uni())
                .await
                .unwrap()
                .unwrap();
            let session = ending.happens(session, &mut peer).await;
            // A reset or the closed connection, never a finished stream.
            let read = timeout(WAIT, video.read_to_end(2 << 20)).await.unwrap();
            assert!(read.is_err(), "{ending:?}: the stream was drained");
            assert!(frames.reserve().is_none(), "{ending:?}");
            drop(session);
        }
    }

    /// The connection's close would discard the rest anyway, but only after
    /// the farewell: the reset comes before it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_side_that_stops_resets_the_frame_stream_before_it_says_so() {
        let (session, peer) = linked(Role::Host, Timing::default(), 1 << 16).await;
        peer.connection
            .set_max_concurrent_uni_streams(VarInt::from_u32(1));
        let frames = session.frame_sender().unwrap();
        give(&frames, vec![0; 1 << 20]).await;
        let mut video = timeout(WAIT, peer.connection.accept_uni())
            .await
            .unwrap()
            .unwrap();
        session.end();
        // Waiting for the reset, not reading, so no more of the frame is let in.
        let reset = timeout(WAIT, video.received_reset()).await.unwrap();
        let code = VarInt::from_u32(Cause::Stopped.code());
        assert_eq!(reset.ok().flatten(), Some(code));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_frame_arrives_after_any_ending() {
        for ending in ENDINGS {
            let (mut session, mut peer) = linked(Role::Helper, ending.timing(), 1 << 16).await;
            let mut frames = session.take_frames().unwrap();
            let mut video = timeout(WAIT, peer.connection.open_uni())
                .await
                .unwrap()
                .unwrap();
            // One waits to be taken and another has arrived behind it.
            video.write_all(&on_wire(b"one")).await.unwrap();
            video.write_all(&on_wire(b"two")).await.unwrap();
            sleep(Duration::from_millis(100)).await;
            assert!(!frames.queue.is_empty(), "{ending:?}: no frame is waiting");
            let session = ending.happens(session, &mut peer).await;
            let next = timeout(WAIT, frames.next()).await.unwrap();
            assert_eq!(next, None, "{ending:?}");
            drop(session);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hosts_session_takes_no_frame_stream() {
        let (_session, peer) = linked(Role::Host, QUICK, 1 << 16).await;
        let opened = timeout(Duration::from_millis(500), peer.connection.open_uni()).await;
        assert!(opened.is_err(), "the host allowed a stream");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_peers_end_message_ends_it() {
        for (role, message) in [(Role::Host, END), (Role::Helper, ENDED)] {
            let (mut session, mut peer) = linked(role, Timing::default(), 1 << 16).await;
            peer.frame(&[message]).await;
            assert_eq!(ended(&mut session).await, SessionEnd::There(Cause::Stopped));
            closes(&session, &peer, Cause::Stopped).await;
        }
    }
}
