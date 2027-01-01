//! The connection of a pairing, kept open as a session (ADR 0028, step 1).
//!
//! Its bidirectional stream carries control messages, each one byte in
//! pairing's framing: `alive`, `viewing`, `keyframe` and the endings, and the
//! control ones of ADR 0030, step 1 (`control-request`, `control-stop`,
//! `control-granted`, `control-refused`, `control-ended`). No clipboard or
//! file. The host may also send frames, on a unidirectional stream (step 4a).
//! After a `control-granted` the helper may open one unidirectional stream of
//! input, for which the host raises its stream limit by one, and which it reads
//! into an [`InputSink`] (see [`crate::input`]). Nothing in this module
//! captures anything, and nothing reaches a portal, libei or a compositor.
//! `org.tunaos.Assist1` holds one for each pairing it makes (step 2), answers
//! its control requests and gives it the sink of a grant (ADR 0030, steps 2a
//! and 3).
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
use std::future::{pending, Future};
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, ConnectionError, RecvStream, SendStream, VarInt};
use iroh::{Endpoint, TransportAddr};
use n0_future::StreamExt;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{interval, sleep, sleep_until, timeout, Instant, MissedTickBehavior};
use tuna_assist::{PairingError, Role};

use crate::discovery::Subnet;
use crate::frames::{FrameReceiver, FrameSender, Frames};
use crate::input::{
    self, Control, InputSender, InputSink, CONTROL_ENDED, CONTROL_GRANTED, CONTROL_REFUSED,
    CONTROL_REQUEST, CONTROL_STOP,
};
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
    /// From the helper only (ADR 0030): asks for control. Not while one is
    /// waiting or control is on.
    ControlRequest,
    /// From the helper only: stops control. Not while it is off.
    ControlStop,
    /// From the host only: answers the request with a yes, and takes the
    /// helper's input stream. Only while a request waits.
    ControlGranted,
    /// From the host only: answers the request with a no. The view goes on.
    ControlRefused,
    /// From the host only: control is over and the view goes on. Only while
    /// control is on.
    ControlEnded,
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
    /// The helper asks for control.
    ControlRequested,
    /// The helper stopped control, which the host has ended and told it.
    ControlStopped,
    /// The helper's input overran for too long: the host has ended control
    /// and told it. The view goes on.
    ControlOverrun,
    /// The host granted control.
    ControlGranted,
    /// The host refused control.
    ControlRefused,
    /// The host ended control. The view goes on.
    ControlEnded,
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
    control: Arc<Control>,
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
        let control = Control::new(connection.clone(), notices.clone());
        let ends = Ends {
            queued,
            stopped,
            report,
            control: control.clone(),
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
            control,
            ended: None,
            started: Instant::now(),
            #[cfg(test)]
            local: checked_against,
        }
    }

    /// For a test to read the paths of.
    #[cfg(test)]
    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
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
            // These change the control state, and queue their own message.
            (Role::Helper, Notice::ControlRequest) => return self.control.ask(),
            (Role::Helper, Notice::ControlStop) => return self.control.stop(),
            (Role::Host, Notice::ControlGranted) => return self.control.grant(),
            (Role::Host, Notice::ControlRefused) => return self.control.refuse(),
            (Role::Host, Notice::ControlEnded) => return self.control.end(),
            _ => return false,
        };
        self.notices.send(message).is_ok()
    }

    /// Where the host's input goes (ADR 0030). Without one, what the helper
    /// sends is checked and dropped. Held keys and buttons are released to it
    /// whenever control ends.
    pub fn set_input_sink(&self, sink: Box<dyn InputSink>) {
        self.control.set_sink(sink);
    }

    /// Releases what is held to the input sink, and drops the sink: what the
    /// helper sends after this goes nowhere.
    pub(crate) fn clear_input_sink(&self) {
        self.control.clear_sink();
    }

    /// How many input messages the host has dropped: a code outside the
    /// tables, a press over the held limit, or the rate.
    pub fn input_dropped(&self) -> u64 {
        self.control.dropped()
    }

    /// The helper's input stream, once the host has granted control. `None` on
    /// the host's side, while control is off or if the stream cannot be
    /// opened. Open it once for each grant.
    pub async fn open_input(&self) -> Option<InputSender> {
        self.input_opening().await
    }

    /// [`open_input`](Self::open_input), borrowing nothing, so that a task of
    /// its own can wait for it. Control is looked at when it is first polled.
    pub(crate) fn input_opening(
        &self,
    ) -> impl Future<Output = Option<InputSender>> + Send + 'static {
        let helper = self.role == Role::Helper;
        let control = Arc::clone(&self.control);
        let connection = self.connection.clone();
        async move {
            if !helper || !control.is_on() {
                return None;
            }
            let send = connection.open_uni().await.ok()?;
            Some(InputSender::new(send))
        }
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

/// Neither the endpoint nor the connection: an endpoint's `Debug` holds its
/// relay's access token.
impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("role", &self.role)
            .field("ended", &self.ended)
            .finish_non_exhaustive()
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
    control: Arc<Control>,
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
        control,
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
        cause = read(role, &mut recv, &heard, &report, &control) => match connection.close_reason() {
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
        end = control_input(role, &connection, &control, &report) => match connection.close_reason() {
            Some(closed) => closed_by(closed),
            None => end,
        },
        // It never finishes before the endpoint closes.
        () = refuse_others(&endpoint) => SessionEnd::Here(Cause::Lost),
    };
    let code = match end {
        SessionEnd::Here(cause) | SessionEnd::There(cause) => VarInt::from_u32(cause.code()),
    };
    // What is held is let go first, whatever the ending.
    control.shutdown();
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

/// The host's input stream. It returns only for a stream or message it does
/// not accept. The helper has none.
async fn control_input(
    role: Role,
    connection: &Connection,
    control: &Control,
    report: &mpsc::UnboundedSender<SessionEvent>,
) -> SessionEnd {
    match role {
        Role::Host => input::host(connection, control, report).await,
        Role::Helper => pending().await,
    }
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
    control: &Control,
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
            (Role::Host, [CONTROL_REQUEST]) if control.requested() => {
                SessionEvent::ControlRequested
            }
            (Role::Host, [CONTROL_STOP]) => {
                if control.stopped() {
                    SessionEvent::ControlStopped
                } else {
                    continue;
                }
            }
            (Role::Helper, [CONTROL_GRANTED]) if control.granted() => SessionEvent::ControlGranted,
            (Role::Helper, [CONTROL_REFUSED]) if control.refused() => SessionEvent::ControlRefused,
            (Role::Helper, [CONTROL_ENDED]) if control.ended() => SessionEvent::ControlEnded,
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
        recv: RecvStream,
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
        // One bound on every wait of the handshake and the first stream: a
        // stalled one fails this test and does not hold the test binary.
        let ((connection, send, recv), accepted) =
            timeout(WAIT, async { tokio::join!(dial, accept) })
                .await
                .expect("the handshake and the first stream to finish");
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
            recv,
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
        let mut heard = peer.recv;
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
        hears(&mut peer.recv, VIEWING).await;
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

    // ADR 0030, step 1: control and the input stream.

    use std::sync::Mutex as StdMutex;

    use crate::input::{
        button_allowed, key_allowed, InputMessage, MAX_HELD_KEYS, MAX_INPUT_LEN,
        MAX_INPUT_PER_SECOND, OVERRUN_LIMIT,
    };

    /// Long enough silence that a test peer need not send `alive`.
    const CALM: Timing = Timing {
        alive: Duration::from_millis(100),
        silence: Duration::from_secs(30),
        lifetime: Duration::from_secs(60),
    };

    /// How long a stream that must not open is waited for. Its limit is in the
    /// handshake's parameters, so a stream that the host allowed opens at once.
    const PROBE: Duration = Duration::from_millis(100);

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Seen {
        Key(u16, bool),
        Button(u16, bool),
        Motion(u16, u16),
        Scroll(i8, i8),
    }

    /// A sink the test can look at.
    #[derive(Clone, Default)]
    struct Recorder(Arc<StdMutex<Vec<Seen>>>);

    impl Recorder {
        fn seen(&self) -> Vec<Seen> {
            self.0.lock().unwrap().clone()
        }

        fn count(&self) -> usize {
            self.0.lock().unwrap().len()
        }
    }

    impl InputSink for Recorder {
        fn key(&mut self, code: u16, pressed: bool) {
            self.0.lock().unwrap().push(Seen::Key(code, pressed));
        }
        fn button(&mut self, code: u16, pressed: bool) {
            self.0.lock().unwrap().push(Seen::Button(code, pressed));
        }
        fn motion(&mut self, x: u16, y: u16) {
            self.0.lock().unwrap().push(Seen::Motion(x, y));
        }
        fn scroll(&mut self, dx: i8, dy: i8) {
            self.0.lock().unwrap().push(Seen::Scroll(dx, dy));
        }
    }

    async fn event(session: &mut Session) -> SessionEvent {
        timeout(WAIT, session.event()).await.expect("an event")
    }

    /// Whether the peer's input stream has a message of its own.
    async fn put(send: &mut SendStream, message: InputMessage) {
        let bytes = message.encode();
        let frame = [&(bytes.len() as u16).to_be_bytes()[..], &bytes].concat();
        send.write_all(&frame).await.unwrap();
    }

    /// A host session whose peer asked for control and was granted it, with
    /// the peer's input stream open and a sink recording.
    async fn controlled() -> (Session, Peer, SendStream, Recorder) {
        let (mut session, mut peer) = linked(Role::Host, CALM, 1 << 16).await;
        let recorder = Recorder::default();
        session.set_input_sink(Box::new(recorder.clone()));
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        assert!(session.send(Notice::ControlGranted));
        hears(&mut peer.recv, CONTROL_GRANTED).await;
        let mut input = timeout(WAIT, peer.connection.open_uni())
            .await
            .expect("the stream limit raised by the grant")
            .unwrap();
        // A stream is only seen by the host once something is on it.
        put(&mut input, InputMessage::Motion { x: 1, y: 2 }).await;
        wait_for(|| recorder.count() == 1).await;
        (session, peer, input, recorder)
    }

    /// Writes `message` five times every 10 ms, about 500 a second, until
    /// control ends or `OVERRUN_LIMIT` and some grace have passed. Each write
    /// is bounded: a stream nobody reads must fail the test, not hang it.
    async fn flood(session: &Session, input: &mut SendStream, message: &[u8]) {
        let began = Instant::now();
        while session.control.is_on() && began.elapsed() < OVERRUN_LIMIT + Duration::from_secs(2) {
            for _ in 0..5 {
                let written = timeout(WAIT, input.write_all(message))
                    .await
                    .expect("a write to the input stream");
                if written.is_err() {
                    break;
                }
            }
            sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_for(mut done: impl FnMut() -> bool) {
        timeout(WAIT, async {
            while !done() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the input to arrive");
    }

    #[test]
    fn the_input_bounds_and_tables_are_the_adrs() {
        assert_eq!(MAX_INPUT_LEN, 16);
        assert_eq!(MAX_INPUT_PER_SECOND, 200);
        assert_eq!(MAX_HELD_KEYS, 64);
        assert_eq!(OVERRUN_LIMIT, Duration::from_secs(2));
        // Power, sleep, wake and suspend, and the media keys.
        for code in [116, 142, 143, 205, 113, 114, 115, 163, 164, 165, 0, 500] {
            assert!(!key_allowed(code), "{code}");
        }
        // Letters, Enter, Ctrl+Alt+Delete's keys, arrows and F24.
        for code in [30, 28, 29, 56, 111, 103, 194] {
            assert!(key_allowed(code), "{code}");
        }
        // Every code of the whole range, so that moving the edge of any range
        // of either table fails: the keys are the ADR's, written out here by
        // their ends, and no other.
        const KEYS: [(u16, u16); 7] = [
            (1, 83),
            (86, 88),
            (96, 100),
            (102, 111),
            (119, 119),
            (125, 127),
            (183, 194),
        ];
        let mut keys = 0;
        for code in 0..=u16::MAX {
            let listed = KEYS
                .iter()
                .any(|&(first, last)| (first..=last).contains(&code));
            assert_eq!(key_allowed(code), listed, "key {code}");
            keys += usize::from(listed);
        }
        assert_eq!(keys, 83 + 3 + 5 + 10 + 1 + 3 + 12);
        // The buttons are 0x110 to 0x114: the left, right, middle, side and
        // extra ones.
        for code in 0..=u16::MAX {
            assert_eq!(
                button_allowed(code),
                (0x110..=0x114).contains(&code),
                "button {code:#x}"
            );
        }
        for code in 0x110..=0x114 {
            assert!(button_allowed(code), "{code:#x}");
        }
        assert!(!button_allowed(0x10f) && !button_allowed(0x115));
    }

    #[test]
    fn an_input_message_is_encoded_within_sixteen_bytes_and_decodes_to_itself() {
        let messages = [
            InputMessage::Key {
                code: 30,
                pressed: true,
            },
            InputMessage::Button {
                code: 0x110,
                pressed: false,
            },
            InputMessage::Motion { x: 65535, y: 0 },
            InputMessage::Scroll { dx: -3, dy: 2 },
        ];
        for message in messages {
            let bytes = message.encode();
            assert!(bytes.len() <= MAX_INPUT_LEN);
            assert_eq!(InputMessage::decode(&bytes), Some(message));
        }
        for bad in [&[][..], &[9], &[1, 0, 30], &[1, 0, 30, 2], &[4, 1]] {
            assert_eq!(InputMessage::decode(bad), None, "{bad:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn control_messages_are_accepted_in_their_places() {
        let (mut session, mut peer) = linked(Role::Host, CALM, 1 << 16).await;
        // Nothing is answered before a request.
        assert!(!session.send(Notice::ControlGranted));
        assert!(!session.send(Notice::ControlRefused));
        assert!(!session.send(Notice::ControlEnded));
        // A stop while control is off is ignored: it can cross `control-ended`.
        peer.frame(&[CONTROL_STOP]).await;
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        // The host answers only a waiting request, and only once.
        assert!(!session.send(Notice::ControlEnded));
        assert!(session.send(Notice::ControlGranted));
        assert!(!session.send(Notice::ControlGranted));
        assert!(!session.send(Notice::ControlRefused));
        hears(&mut peer.recv, CONTROL_GRANTED).await;
        peer.frame(&[CONTROL_STOP]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlStopped);
        hears(&mut peer.recv, CONTROL_ENDED).await;
        // A second stop crosses the first and changes nothing.
        peer.frame(&[CONTROL_STOP]).await;
        // After `control-ended` the helper may ask again.
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        assert!(session.send(Notice::ControlRefused));
        hears(&mut peer.recv, CONTROL_REFUSED).await;
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        assert!(session.send(Notice::ControlGranted));
        hears(&mut peer.recv, CONTROL_GRANTED).await;
        assert!(session.send(Notice::ControlEnded));
        hears(&mut peer.recv, CONTROL_ENDED).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_duplicate_or_wrong_direction_control_message_ends_it() {
        let granted: &[(Role, &[&[u8]])] = &[
            // A request while one waits, or while control is on.
            (Role::Host, &[&[CONTROL_REQUEST], &[CONTROL_REQUEST]]),
            // What only the host says, with or without a request waiting.
            (Role::Host, &[&[CONTROL_GRANTED]]),
            (Role::Host, &[&[CONTROL_REFUSED]]),
            (Role::Host, &[&[CONTROL_ENDED]]),
            (Role::Host, &[&[CONTROL_REQUEST], &[CONTROL_GRANTED]]),
            (Role::Host, &[&[CONTROL_REQUEST], &[CONTROL_REFUSED]]),
            (Role::Host, &[&[CONTROL_REQUEST], &[CONTROL_ENDED]]),
            // What only the helper says.
            (Role::Helper, &[&[CONTROL_REQUEST]]),
            (Role::Helper, &[&[CONTROL_STOP]]),
            // An answer to nothing.
            (Role::Helper, &[&[CONTROL_GRANTED]]),
            (Role::Helper, &[&[CONTROL_REFUSED]]),
            (Role::Helper, &[&[CONTROL_ENDED]]),
        ];
        for (role, messages) in granted {
            let (mut session, mut peer) = linked(*role, CALM, 1 << 16).await;
            for message in *messages {
                peer.frame(message).await;
            }
            assert_eq!(
                ended(&mut session).await,
                SessionEnd::Here(Cause::Protocol),
                "{role:?} {messages:?}"
            );
            closes(&session, &peer, Cause::Protocol).await;
        }
        // A request, or what only the host says, while control is on.
        for message in [
            CONTROL_REQUEST,
            CONTROL_GRANTED,
            CONTROL_REFUSED,
            CONTROL_ENDED,
        ] {
            let (mut session, mut peer, _input, _) = controlled().await;
            peer.frame(&[message]).await;
            assert_eq!(
                ended(&mut session).await,
                SessionEnd::Here(Cause::Protocol),
                "{message}"
            );
            closes(&session, &peer, Cause::Protocol).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_helper_follows_the_hosts_answers_in_the_same_order() {
        let (mut session, mut peer) = linked(Role::Helper, CALM, 1 << 16).await;
        // Not before it asked, and not twice.
        assert!(!session.send(Notice::ControlStop));
        assert!(session.send(Notice::ControlRequest));
        assert!(!session.send(Notice::ControlRequest));
        // The host's answers are not the helper's to give.
        assert!(!session.send(Notice::ControlGranted));
        assert!(!session.send(Notice::ControlRefused));
        assert!(!session.send(Notice::ControlEnded));
        hears(&mut peer.recv, CONTROL_REQUEST).await;
        peer.frame(&[CONTROL_REFUSED]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRefused);
        assert!(session.send(Notice::ControlRequest));
        hears(&mut peer.recv, CONTROL_REQUEST).await;
        peer.frame(&[CONTROL_GRANTED]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlGranted);
        assert!(!session.send(Notice::ControlRequest));
        assert!(session.send(Notice::ControlStop));
        hears(&mut peer.recv, CONTROL_STOP).await;
        peer.frame(&[CONTROL_ENDED]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlEnded);
        // The host side's notices are not the helper's, and the reverse.
        assert!(!session.send(Notice::ControlGranted) && !session.send(Notice::ControlEnded));
        // The helper's own are not the host's: nothing is asked for, nor queued.
        let (host, _peer) = linked(Role::Host, CALM, 1 << 16).await;
        assert!(!host.send(Notice::ControlRequest) && !host.send(Notice::ControlStop));
        assert!(!host.control.is_on());
        // A host's stream is the helper's frame stream, and is not read as
        // input: the helper takes none, and its session goes on.
        let mut frames = session.take_frames().unwrap();
        let mut video = timeout(WAIT, peer.connection.open_uni())
            .await
            .expect("the helper's one stream for frames")
            .unwrap();
        video.write_all(&on_wire(b"a frame")).await.unwrap();
        let got = timeout(WAIT, frames.next()).await.expect("a frame");
        assert_eq!(got.as_deref(), Some(&b"a frame"[..]));
        assert!(session.ended.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refusal_and_a_silent_wait_leave_the_view() {
        let (mut session, mut peer) = linked(Role::Host, CALM, 1 << 16).await;
        assert!(session.send(Notice::Viewing));
        hears(&mut peer.recv, VIEWING).await;
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        // No answer for a while, as before a timeout.
        sleep(Duration::from_millis(250)).await;
        assert!(session.send(Notice::ControlRefused));
        hears(&mut peer.recv, CONTROL_REFUSED).await;
        // The view is still up: the session answers and sends on.
        peer.frame(&[KEYFRAME]).await;
        assert_eq!(event(&mut session).await, SessionEvent::Keyframe);
        assert!(session.send(Notice::Viewing));
        hears(&mut peer.recv, VIEWING).await;
        assert!(session.ended.is_none());
        // And a stream cannot be opened: nothing was granted.
        let opened = timeout(PROBE, peer.connection.open_uni()).await;
        assert!(opened.is_err(), "a refusal left a stream allowed");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_input_stream_opens_without_a_grant_and_one_opened_after_the_end_ends_it() {
        let (mut session, mut peer) = linked(Role::Host, CALM, 1 << 16).await;
        let opened = timeout(PROBE, peer.connection.open_uni()).await;
        assert!(opened.is_err(), "the host allowed a stream before a grant");
        // The grant raises the limit by one, after the connection is up.
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        assert!(session.send(Notice::ControlGranted));
        hears(&mut peer.recv, CONTROL_GRANTED).await;
        assert!(session.send(Notice::ControlEnded));
        hears(&mut peer.recv, CONTROL_ENDED).await;
        // The credit of that grant is still there, but control is off.
        let mut input = timeout(WAIT, peer.connection.open_uni())
            .await
            .expect("the credit of the grant")
            .unwrap();
        put(&mut input, InputMessage::Motion { x: 0, y: 0 }).await;
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Protocol));
        closes(&session, &peer, Cause::Protocol).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replacing_the_sink_releases_what_the_old_one_holds() {
        let (session, _peer, _input, old) = holding().await;
        let new = Recorder::default();
        session.set_input_sink(Box::new(new.clone()));
        assert_eq!(released(&old), RELEASES);
        assert!(session.send(Notice::ControlEnded));
        assert_eq!(released(&old), RELEASES, "the old sink heard more");
        assert_eq!(new.seen(), []);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_input_stream_in_one_grant_ends_the_session() {
        // After the first finished: the grant's one stream is taken.
        let (mut session, peer, mut input, _) = controlled().await;
        input.finish().unwrap();
        let mut second = timeout(WAIT, peer.connection.open_uni())
            .await
            .expect("the credit of the finished stream")
            .unwrap();
        put(&mut second, InputMessage::Motion { x: 3, y: 4 }).await;
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Protocol));
        closes(&session, &peer, Cause::Protocol).await;
        drop((session, peer, input, second));

        // Beside the first, which is reset as the second is opened.
        let (mut session, peer, mut input, _) = controlled().await;
        // The grant gave one stream: no second while the first is open.
        let beside = timeout(PROBE, peer.connection.open_uni()).await;
        assert!(beside.is_err(), "a grant allowed two streams");
        input.reset(VarInt::from_u32(1)).unwrap();
        let mut second = timeout(WAIT, peer.connection.open_uni())
            .await
            .expect("the credit of the reset stream")
            .unwrap();
        put(&mut second, InputMessage::Motion { x: 3, y: 4 }).await;
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Protocol));
        closes(&session, &peer, Cause::Protocol).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_input_stream_beside_the_first_ends_the_session() {
        // Grant, end, grant: the host's limit only rises, so it now allows two
        // streams, and this grant has taken none.
        let (mut session, mut peer) = linked(Role::Host, CALM, 1 << 16).await;
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        assert!(session.send(Notice::ControlGranted));
        hears(&mut peer.recv, CONTROL_GRANTED).await;
        assert!(session.send(Notice::ControlEnded));
        hears(&mut peer.recv, CONTROL_ENDED).await;
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        assert!(session.send(Notice::ControlGranted));
        hears(&mut peer.recv, CONTROL_GRANTED).await;
        // Both streams open, as the limit is two. The host takes the first and
        // sees the second while it reads it.
        let mut first = timeout(WAIT, peer.connection.open_uni())
            .await
            .expect("the first credit")
            .unwrap();
        let mut second = timeout(WAIT, peer.connection.open_uni())
            .await
            .expect("the second credit")
            .unwrap();
        put(&mut first, InputMessage::Motion { x: 1, y: 2 }).await;
        put(&mut second, InputMessage::Motion { x: 3, y: 4 }).await;
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Protocol));
        closes(&session, &peer, Cause::Protocol).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_malformed_or_over_long_input_message_ends_the_session() {
        let over_long = [0, MAX_INPUT_LEN as u8 + 1];
        let cases: [&[u8]; 4] = [&over_long, &[0, 1, 9], &[0, 4, 1, 0, 30, 2], &[0, 2, 4, 1]];
        for bytes in cases {
            let (mut session, peer, mut input, _) = controlled().await;
            input.write_all(bytes).await.unwrap();
            assert_eq!(
                ended(&mut session).await,
                SessionEnd::Here(Cause::Protocol),
                "{bytes:?}"
            );
            closes(&session, &peer, Cause::Protocol).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn input_is_passed_and_a_code_outside_the_tables_is_dropped_and_counted() {
        let (session, _peer, mut input, recorder) = controlled().await;
        for message in [
            InputMessage::Key {
                code: 30,
                pressed: true,
            },
            InputMessage::Key {
                code: 116,
                pressed: true,
            },
            InputMessage::Key {
                code: 114,
                pressed: true,
            },
            InputMessage::Key {
                code: 30,
                pressed: false,
            },
            InputMessage::Button {
                code: 0x110,
                pressed: true,
            },
            InputMessage::Button {
                code: 0x120,
                pressed: true,
            },
            InputMessage::Button {
                code: 0x110,
                pressed: false,
            },
            InputMessage::Scroll { dx: 0, dy: -2 },
            InputMessage::Scroll { dx: 100, dy: 0 },
            // The largest step is 16, in either direction and on either axis.
            InputMessage::Scroll { dx: 16, dy: -16 },
            InputMessage::Scroll { dx: -16, dy: 16 },
            InputMessage::Scroll { dx: 17, dy: 0 },
            InputMessage::Scroll { dx: 0, dy: 17 },
            InputMessage::Scroll { dx: -17, dy: 0 },
            InputMessage::Scroll { dx: 0, dy: -17 },
            // A release of what is not held.
            InputMessage::Key {
                code: 31,
                pressed: false,
            },
            InputMessage::Button {
                code: 0x111,
                pressed: false,
            },
            InputMessage::Motion { x: 65535, y: 3 },
        ] {
            put(&mut input, message).await;
        }
        wait_for(|| recorder.count() == 9).await;
        assert_eq!(
            recorder.seen(),
            [
                Seen::Motion(1, 2),
                Seen::Key(30, true),
                Seen::Key(30, false),
                Seen::Button(0x110, true),
                Seen::Button(0x110, false),
                Seen::Scroll(0, -2),
                Seen::Scroll(16, -16),
                Seen::Scroll(-16, 16),
                Seen::Motion(65535, 3),
            ]
        );
        assert_eq!(session.input_dropped(), 10);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_hundred_messages_a_second_are_delivered_and_the_excess_dropped() {
        let (mut session, _peer, mut input, recorder) = controlled().await;
        // One was delivered already.
        for i in 0..250u16 {
            put(&mut input, InputMessage::Motion { x: i, y: 0 }).await;
        }
        wait_for(|| session.input_dropped() == 51).await;
        assert_eq!(recorder.count(), MAX_INPUT_PER_SECOND);
        // Not an overrun that lasted: control and the session are still on.
        assert!(session.control.is_on());
        assert!(session.ended.is_none());
        assert!(timeout(Duration::from_millis(100), session.event())
            .await
            .is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_two_second_overrun_ends_control_and_not_the_view() {
        let (mut session, mut peer, mut input, _recorder) = controlled().await;
        // About 500 a second, for longer than the limit.
        flood(&session, &mut input, &[0, 5, 3, 0, 1, 0, 1]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlOverrun);
        hears(&mut peer.recv, CONTROL_ENDED).await;
        assert!(!session.control.is_on());
        // The host stops the input stream with its own code, not the one a
        // dropped stream is stopped with.
        let told = timeout(WAIT, input.stopped())
            .await
            .expect("the stream to be stopped");
        assert!(
            matches!(told, Ok(Some(code)) if code == VarInt::from_u32(1)),
            "{told:?}"
        );
        // The view is not ended, and the helper may ask again.
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        assert!(session.ended.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_more_than_sixty_four_keys_are_held() {
        let (session, _peer, mut input, recorder) = controlled().await;
        // 65 distinct keys: 1..=65 are all in the table.
        for code in 1..=65u16 {
            put(
                &mut input,
                InputMessage::Key {
                    code,
                    pressed: true,
                },
            )
            .await;
        }
        // A key already held can be pressed again, and a held one released.
        put(
            &mut input,
            InputMessage::Key {
                code: 1,
                pressed: true,
            },
        )
        .await;
        put(
            &mut input,
            InputMessage::Key {
                code: 2,
                pressed: false,
            },
        )
        .await;
        put(
            &mut input,
            InputMessage::Key {
                code: 65,
                pressed: true,
            },
        )
        .await;
        wait_for(|| session.input_dropped() == 1).await;
        wait_for(|| recorder.count() == 1 + 64 + 1 + 1 + 1).await;
        let pressed = recorder
            .seen()
            .into_iter()
            .filter(|seen| matches!(seen, Seen::Key(65, true)))
            .count();
        assert_eq!(pressed, 1, "the 65th key was held at the 64th place");
    }

    /// Presses a key and a button, then returns what a release should be.
    async fn holding() -> (Session, Peer, SendStream, Recorder) {
        let (session, peer, mut input, recorder) = controlled().await;
        put(
            &mut input,
            InputMessage::Key {
                code: 30,
                pressed: true,
            },
        )
        .await;
        put(
            &mut input,
            InputMessage::Key {
                code: 29,
                pressed: true,
            },
        )
        .await;
        put(
            &mut input,
            InputMessage::Button {
                code: 0x110,
                pressed: true,
            },
        )
        .await;
        wait_for(|| recorder.count() == 4).await;
        (session, peer, input, recorder)
    }

    fn released(recorder: &Recorder) -> Vec<Seen> {
        recorder.seen()[4..].to_vec()
    }

    const RELEASES: [Seen; 3] = [
        Seen::Button(0x110, false),
        Seen::Key(29, false),
        Seen::Key(30, false),
    ];

    #[tokio::test(flavor = "multi_thread")]
    async fn every_ending_of_control_releases_what_is_held() {
        // The host ends it.
        let (session, mut peer, _input, recorder) = holding().await;
        assert!(session.send(Notice::ControlEnded));
        assert_eq!(released(&recorder), RELEASES);
        hears(&mut peer.recv, CONTROL_ENDED).await;
        drop((session, peer, _input));

        // The helper stops it.
        let (mut session, mut peer, _input, recorder) = holding().await;
        peer.frame(&[CONTROL_STOP]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlStopped);
        assert_eq!(released(&recorder), RELEASES);
        drop((session, peer, _input));

        // The input stream finishes while control is on.
        let (session, _peer, mut input, recorder) = holding().await;
        input.finish().unwrap();
        wait_for(|| recorder.count() == 7).await;
        assert_eq!(released(&recorder), RELEASES);
        assert!(session.control.is_on());
        drop((session, _peer, input));

        // An overrun.
        let (mut session, _peer, mut input, recorder) = holding().await;
        flood(&session, &mut input, &[0, 3, 4, 0, 0]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlOverrun);
        assert_eq!(recorder.seen()[recorder.count() - 3..], RELEASES);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_ending_of_the_session_releases_what_is_held() {
        // This side ends it.
        let (mut session, _peer, _input, recorder) = holding().await;
        session.end();
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Stopped));
        assert_eq!(released(&recorder), RELEASES);
        drop((session, _peer, _input));

        // The peer closes the connection.
        let (mut session, peer, _input, recorder) = holding().await;
        peer.connection.close(VarInt::from_u32(1), b"");
        assert_eq!(ended(&mut session).await, SessionEnd::There(Cause::Stopped));
        assert_eq!(released(&recorder), RELEASES);
        drop((session, peer, _input));

        // A protocol error.
        let (mut session, mut peer, _input, recorder) = holding().await;
        peer.frame(&[99]).await;
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Protocol));
        assert_eq!(released(&recorder), RELEASES);
        drop((session, peer, _input));

        // Silence.
        let timing = Timing {
            silence: Duration::from_millis(1500),
            ..CALM
        };
        let (mut session, mut peer) = linked(Role::Host, timing, 1 << 16).await;
        let recorder = Recorder::default();
        session.set_input_sink(Box::new(recorder.clone()));
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        assert!(session.send(Notice::ControlGranted));
        hears(&mut peer.recv, CONTROL_GRANTED).await;
        let mut input = timeout(WAIT, peer.connection.open_uni())
            .await
            .expect("the stream limit raised by the grant")
            .unwrap();
        put(
            &mut input,
            InputMessage::Key {
                code: 30,
                pressed: true,
            },
        )
        .await;
        wait_for(|| recorder.count() == 1).await;
        assert_eq!(ended(&mut session).await, SessionEnd::Here(Cause::Silence));
        assert_eq!(recorder.seen(), [Seen::Key(30, true), Seen::Key(30, false)]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn control_ending_resets_the_input_stream_and_discards_what_is_in_flight() {
        let (mut session, mut peer, mut input, recorder) = controlled().await;
        assert!(session.send(Notice::ControlEnded));
        hears(&mut peer.recv, CONTROL_ENDED).await;
        let told = timeout(WAIT, input.stopped())
            .await
            .expect("the stream to be reset");
        // The host's own code, not the one a dropped stream is reset with.
        assert!(
            matches!(told, Ok(Some(code)) if code == VarInt::from_u32(1)),
            "{told:?}"
        );
        // What was already on its way is not an error, and is not passed on.
        let _ = input.write_all(&[0, 4, 1, 0, 30, 1]).await;
        sleep(Duration::from_millis(100)).await;
        assert_eq!(recorder.count(), 1);
        assert!(timeout(Duration::from_millis(100), session.event())
            .await
            .is_err());
        assert!(session.ended.is_none());
        // A message that was read just before the end reaches `apply` with
        // control off: the stream is reset, so only a direct call shows it is
        // discarded, and not counted as dropped.
        session.control.apply(InputMessage::Motion { x: 9, y: 9 });
        session.control.apply(InputMessage::Key {
            code: 30,
            pressed: true,
        });
        assert_eq!(recorder.count(), 1);
        assert_eq!(session.input_dropped(), 0);
        // A later grant has its own stream, and the old one gave nothing.
        peer.frame(&[CONTROL_REQUEST]).await;
        assert_eq!(event(&mut session).await, SessionEvent::ControlRequested);
        assert!(session.send(Notice::ControlGranted));
        hears(&mut peer.recv, CONTROL_GRANTED).await;
        let mut again = timeout(WAIT, peer.connection.open_uni())
            .await
            .expect("the credit of the second grant")
            .unwrap();
        put(&mut again, InputMessage::Motion { x: 5, y: 6 }).await;
        wait_for(|| recorder.count() == 2).await;
        assert_eq!(recorder.seen()[1], Seen::Motion(5, 6));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_helper_sends_input_to_a_host_over_the_session() {
        let (mut host, helper_peer) = linked(Role::Host, CALM, 1 << 16).await;
        // A real helper session on the other end of that connection.
        let Peer {
            connection,
            send,
            recv,
            _endpoint,
        } = helper_peer;
        let mut helper = Session::start(
            Role::Helper,
            Link {
                endpoint: _endpoint,
                connection,
                send,
                recv,
            },
            CALM,
            None,
        );
        let recorder = Recorder::default();
        host.set_input_sink(Box::new(recorder.clone()));
        assert!(helper.open_input().await.is_none(), "control is off");
        assert!(helper.send(Notice::ControlRequest));
        assert_eq!(event(&mut host).await, SessionEvent::ControlRequested);
        assert!(host.send(Notice::ControlGranted));
        assert_eq!(event(&mut helper).await, SessionEvent::ControlGranted);
        let mut input = timeout(WAIT, helper.open_input())
            .await
            .expect("the input stream to open")
            .expect("the input stream");
        input
            .send(InputMessage::Key {
                code: 30,
                pressed: true,
            })
            .await
            .unwrap();
        wait_for(|| recorder.count() == 1).await;
        assert_eq!(recorder.seen(), [Seen::Key(30, true)]);
        assert!(host.send(Notice::ControlEnded));
        assert_eq!(event(&mut helper).await, SessionEvent::ControlEnded);
        assert_eq!(recorder.seen()[1], Seen::Key(30, false));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn closed_completes_once_the_session_ends() {
        for role in [Role::Host, Role::Helper] {
            let (session, _peer) = linked(role, QUICK, 1 << 16).await;
            session.end();
            timeout(WAIT, session.closed())
                .await
                .expect("closed to complete once the session ends");
        }
    }
}
