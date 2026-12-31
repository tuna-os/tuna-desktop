//! `org.tunaos.Assist1` on the session bus: both sides of attended remote
//! help (ADR 0023, step 3b-ii, and ADR 0028, steps 2, 3 and 4b-ii).
//! `tuna-assisted` serves it. It pairs, holds the session, asks the ScreenCast
//! portal for the screen and, once granted, sends it to the helper as VP8
//! frames. There is no viewer yet: the helper's side hands the frames to its
//! caller on a pipe, if it asked with `OpenFrames`, and discards them if not.
//!
//! The person who wants help uses these:
//!
//! - `StartInvitation() -> (s code, s label)`: makes an invitation for the
//!   person's p2panda identity, listens on the local network and announces it
//!   there. The code and the label go to the caller only. Fails with
//!   `…Error.NoAccount` when `org.tunaos.Identity1` has no account,
//!   `…Error.Busy` while an invitation waits (anyone's), `…Error.NoNetwork`
//!   with no local-network address, and `…Error.Failed` otherwise.
//! - `CancelInvitation()`: ends the caller's invitation, if it still waits.
//!   A helper in a run is sent the refusal. An invitation that a helper has
//!   already claimed stays paired, and `StateChanged` follows.
//! - `GetState() -> (s state, s peer_key, s user_id)`: `state` is `waiting`,
//!   `paired`, `ended` (the session is over), `cancelled`, `expired`,
//!   `too-many-attempts` or `failed`. When paired or ended, `peer_key` is the
//!   helper's identity key in hex and `user_id` its Matrix ID, only if
//!   `ResolveIdentityKey` verifies it.
//! - `StateChanged(s state, s peer_key, s user_id)`: sent to the caller that
//!   started the invitation, and to nobody else.
//! - `Allow()`: the person's yes to the paired helper. The service then asks
//!   the ScreenCast portal for one monitor, and the portal asks the person.
//!   Only after that grant is the screen read; the helper is told that it is
//!   viewing once the encoder runs, and gets frames from then on.
//!   It fails with `…Error.Failed` until `paired` has been reported,
//!   after an earlier answer, and once the session is over. A session that
//!   ends first cuts the Matrix ID lookup short, on both sides: `paired` and
//!   `Pair` then come with no `user_id`.
//! - `Refuse()`: ends the session. It may come before `paired` is reported.
//!   It fails with `…Error.Failed` with no session that waits for an answer.
//! - `AnswerControl(b allow)`: answers a helper's control request (ADR 0030,
//!   step 2a). On `true`, the service opens a separate `RemoteDesktop` portal
//!   session (keyboard and pointer, no linked stream) on its own bus connection
//!   and grants control only after portal `Start` and `ConnectToEIS` succeed,
//!   from when the helper's input goes to the compositor, the pointer only on
//!   the shared monitor (step 3); on `false`, portal
//!   refusal, or a 60 s answer timeout, control is refused and the ScreenCast
//!   view continues.
//! - `StopControl()`: ends control while keeping the ScreenCast view running
//!   (usable by either the host or the helper owner).
//! - `ControlChanged(s side, s state)`: sent to the session's owning caller
//!   alone when control changes (`requested`, `granted`, `refused`, `ended`).
//!
//! With neither within 60 s of the claim, the session ends. It also ends when
//! the host's screen locks, before the answer or after it (a lock state that
//! cannot be read before the answer is tried again until then), and when the
//! portal cancels, fails or closes its session, and when the video fails. Every
//! ending stops the video pipeline, discards the frames not yet sent and
//! withdraws what was asked of the portal, and `End`, `Refuse` and `StopBrowsing` return
//! once it is withdrawn.
//!
//! `CancelInvitation`, `GetState`, `Allow` and `Refuse` fail with
//! `…Error.AccessDenied` for any other connection. An invitation, and the
//! session it leads to, also end when its caller leaves the bus or the service
//! stops.
//!
//! The helper uses these:
//!
//! - `StartBrowsing()`: looks for waiting invitations on the local network,
//!   for the caller, and announces nothing. Fails with `…Error.NoAccount` or
//!   `…Error.NoNetwork` as `StartInvitation` does, `…Error.Busy` while anyone
//!   browses, and `…Error.Failed` otherwise.
//! - `RequestControl()`: asks the host for remote control while a session is
//!   live, failing if a request is already waiting or control is on.
//! - `StopBrowsing()`: ends that, and a pairing in progress. It returns once
//!   the pairing is over: the host is sent the refusal. After the helper's
//!   last message the host may claim, so the run is waited for instead, and
//!   `Pair` reports its result, with no `user_id`; that session is ended at
//!   once. It ends a live session too, and returns once it is closed.
//! - `ListHosts() -> a(ssb)`: each host's id (its endpoint key in hex), its
//!   label, and whether it is contested: another key announces the same
//!   invitation, so the person is to be warned.
//! - `HostsChanged(a(ssb))`: that list, sent to the browsing caller alone.
//! - `Pair(s id, s code) -> (s peer_key, s user_id)`: one run against the host
//!   the person chose, with the code they typed; the service never chooses
//!   and never retries. Before anything is sent, it fails with `…Error.Busy`
//!   while a pairing runs, `…Error.UnknownHost`, `…Error.InvalidCode`,
//!   `…Error.NoAccount` as `StartInvitation` does, or `…Error.NoNetwork` with
//!   no local network, or none that holds an address of the host.
//!   `…Error.Failed`, with no detail about the host's side, means the run did
//!   not pair or was stopped, or the identity service or the endpoint failed.
//! - `OpenFrames() -> h`: the read end of a new pipe for the frames of the
//!   caller's next session, to be called before `Pair`. Each frame is a
//!   four-byte big-endian length, then that many bytes of one VP8 frame (at
//!   most [`MAX_FRAME_LEN`](crate::MAX_FRAME_LEN)), from the first one the
//!   host sends. It fails with `…Error.Failed` while the search already has a
//!   pipe no session has taken, while a pairing runs or its session is live,
//!   and if no pipe can be made. A run that does not pair leaves the pipe for
//!   the next `Pair`. The write end is closed when the session or the search
//!   ends, so the reader then gets the end of the pipe, after at most what the
//!   pipe still holds; the last frame may be cut short. A reader that does not
//!   read holds up the host's frames and nothing else. Once the read end is
//!   closed, the frames are discarded.
//! - `OpenInput() -> h`: the write end of a new pipe for the helper's input,
//!   once for each grant of control (ADR 0030, step 4b-i). The app writes
//!   each [`InputMessage`] as the input stream carries it: a two-byte
//!   big-endian length of at most [`MAX_INPUT_LEN`](crate::MAX_INPUT_LEN),
//!   then its bytes. It fails with `…Error.Failed` while control is not on, a
//!   second time in a grant and if no pipe can be made. The read end is closed
//!   when control or the session ends, and what was not yet read is discarded.
//!   An unknown, malformed or over-long message closes it and stops control,
//!   and the view goes on. The host's limits are the host's to apply.
//!
//! `StopBrowsing`, `ListHosts`, `OpenFrames` and `Pair` fail with `…Error.AccessDenied` for
//! any other connection than the one that browses, and `OpenInput` for any
//! other than the one whose pairing it is. Browsing, pairing and the session also end when their
//! caller leaves the bus or the service stops.
//!
//! The helper's session belongs to its search: the pairing's slot holds the
//! run and then the session, so `Pair` is `…Error.Busy` until both are over,
//! and whatever ends the search ends the session.
//!
//! Sessions, on both sides:
//!
//! - `End()`: ends the caller's live sessions, and returns once they are
//!   closed. It does nothing to one already over. It fails with
//!   `…Error.Failed` when the caller has an invitation or a search but no
//!   session, and `…Error.AccessDenied` when it has neither.
//! - `SessionEnded(s side, s reason)`: sent once, to the session's caller
//!   alone, if it is still on the bus. `side` is `host` or `helper`. `reason`
//!   is `ended` (this side's `End` or `StopBrowsing`, or the service
//!   stopping), `refused`, `no-answer`, `ended-by-peer` (the other side said
//!   so: the helper is not told a refusal from any other choice), `silence`,
//!   `lifetime`, `protocol`, `flood`, `lost` or `off-subnet`; on the host also
//!   `locked`, `no-lock-state` (the lock state cannot be read, so the screen
//!   is not asked for), `portal`, `no-video` (GStreamer or an element of the
//!   pipeline, such as `pipewiresrc`, is missing) or `video` (the pipeline
//!   failed). It comes after
//!   the host's `StateChanged("paired", …)`, but may come before `Pair`
//!   returns, so subscribe first.
//!
//! A pairing is not consent: the screen is asked for only after `Allow`, and
//! nothing is controlled. The code is not
//! logged, kept or put in an error. It is wiped from the service's own
//! buffers; the D-Bus library's copies of the messages are not.

use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::os::fd::{AsRawFd, RawFd};
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gstreamer as gst;
use iroh::Endpoint;
use n0_future::StreamExt;
use p2panda_core::{Signature, VerifyingKey};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::pipe;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch, Mutex};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{sleep_until, timeout, Instant as Deadline};
use tuna_assist::{EndReason, Invitation, InvitationCode, SigningRequest};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::names::{BusName, OwnedUniqueName};
use zbus::object_server::SignalEmitter;
use zeroize::Zeroizing;

use crate::discovery::{label, FoundHost, Subnet};
use crate::eis::Monitor;
use crate::encoder::{EncodeError, Encoder};
use crate::frames::{FrameReceiver, FrameSender};
use crate::helper::pair_session_until;
use crate::host::{HostError, PairingHost};
use crate::input::{InputMessage, InputSender, InputSink, MAX_INPUT_LEN};
use crate::interfaces::lan_subnets;
use crate::mdns::LanBrowser;
use crate::portal::{self, Grant};
use crate::session::{Cause, Notice, Session, SessionEnd, SessionEvent, Timing};
use crate::signer::{IdentitySigner, SignError};
use crate::wire::{self, RunError};

pub const BUS_NAME: &str = "org.tunaos.Assist1";
pub const OBJECT_PATH: &str = "/org/tunaos/Assist1";
pub const INTERFACE: &str = "org.tunaos.Assist1";

const IDENTITY_NAME: &str = "org.tunaos.Identity1";
const IDENTITY_PATH: &str = "/org/tunaos/Identity1";

/// How long the helper's Matrix ID is looked for before the pairing is
/// reported without one.
const RESOLVE: Duration = Duration::from_secs(10);

/// How long the host's person has to answer, from the claim (ADR 0028).
const ANSWER: Duration = Duration::from_secs(60);

/// How long the host's person has to answer a control request (ADR 0030).
const CONTROL_ANSWER: Duration = Duration::from_secs(60);

/// Minimum time after a control answer before another control request is
/// prompted (ADR 0030).
const CONTROL_COOLDOWN: Duration = Duration::from_secs(10);

/// How long the screen side is given to say why, when the video fails: the
/// portal taking the stream away breaks the pipeline too.
const ACCOUNT: Duration = Duration::from_millis(500);

/// Where the service listens, how it announces and browses, and how long it
/// waits for an answer. The shipped binary has only [`Lan::installed`]; tests
/// have their own.
struct Lan {
    answer: Duration,
    control_answer: Duration,
    control_cooldown: Duration,
    /// The limits of each session.
    timing: Timing,
    addresses: Box<dyn Fn() -> Vec<Subnet> + Send + Sync>,
    announce: Box<Announce>,
    browse: Box<Browse>,
    /// A new bus connection for one session's portal request.
    screen_bus: Arc<ScreenBus>,
    /// The video source of a granted screen.
    source: Arc<Source>,
}

/// Makes the source for a node on the portal's PipeWire remote.
type Source = dyn Fn(RawFd, u32) -> Result<gst::Element, EncodeError> + Send + Sync + 'static;

type ScreenBus = dyn Fn() -> Pin<Box<dyn Future<Output = zbus::Result<zbus::Connection>> + Send>>
    + Send
    + Sync
    + 'static;

type Announce =
    dyn Fn(&Endpoint, [u8; 16]) -> Result<Box<dyn Send>, RunError> + Send + Sync + 'static;

type Browse = dyn Fn(Vec<Subnet>) -> Pin<Box<dyn Future<Output = Result<LanBrowser, RunError>> + Send>>
    + Send
    + Sync
    + 'static;

impl Lan {
    fn installed() -> Self {
        Self {
            answer: ANSWER,
            control_answer: CONTROL_ANSWER,
            control_cooldown: CONTROL_COOLDOWN,
            timing: Timing::default(),
            addresses: Box::new(lan_subnets),
            announce: Box::new(|endpoint, invitation| {
                Ok(Box::new(crate::mdns::announce(endpoint, invitation)?))
            }),
            browse: Box::new(|subnets| Box::pin(LanBrowser::start(subnets))),
            screen_bus: Arc::new(|| Box::pin(zbus::Connection::session())),
            source: Arc::new(portal::pipewire_source),
        }
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.tunaos.Assist1.Error")]
enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    NoAccount(String),
    Busy(String),
    NoNetwork(String),
    AccessDenied(String),
    UnknownHost(String),
    InvalidCode(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Waiting,
    Paired {
        peer: String,
        user_id: String,
    },
    /// Paired, and the session is over.
    Ended {
        peer: String,
        user_id: String,
    },
    Cancelled,
    Expired,
    TooManyAttempts,
    Failed,
}

impl Status {
    /// The state, the peer's key and its Matrix ID, as D-Bus gives them.
    fn fields(&self) -> (&str, &str, &str) {
        match self {
            Self::Waiting => ("waiting", "", ""),
            Self::Paired { peer, user_id } => ("paired", peer, user_id),
            Self::Ended { peer, user_id } => ("ended", peer, user_id),
            Self::Cancelled => ("cancelled", "", ""),
            Self::Expired => ("expired", "", ""),
            Self::TooManyAttempts => ("too-many-attempts", "", ""),
            Self::Failed => ("failed", "", ""),
        }
    }
}

/// What this side's caller has said about a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Say {
    Nothing,
    /// The host's person allows: the portal may be asked for the screen.
    Allow,
    /// End it, for this reason.
    End(&'static str),
}

/// Tells a run, or the session it led to, what the caller says. Whoever runs
/// it holds the receiver until it is over, and the connection closed.
type Control = watch::Sender<Say>;

/// Returns once the caller has said to end. Also when the slot is dropped, and
/// the sender with it.
async fn ending(say: &mut watch::Receiver<Say>) -> &'static str {
    match say.wait_for(|say| matches!(say, Say::End(_))).await {
        Ok(say) => match *say {
            Say::End(why) => why,
            Say::Nothing | Say::Allow => "ended",
        },
        Err(_) => "ended",
    }
}

/// The host's side of the screen request ([`portal::screen`]).
struct Screen {
    /// Sent once, when the person's yes is taken.
    allow: Option<oneshot::Sender<()>>,
    /// Why the screen side ends the session.
    ended: oneshot::Receiver<&'static str>,
    /// Sent when the granted screen is being encoded.
    viewing: oneshot::Receiver<()>,
    /// [`show`]. Dropping it stops the pipeline.
    picture: Pin<Box<dyn Future<Output = &'static str> + Send>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostControlPhase {
    Off,
    Requested,
    Authorizing,
    On,
    Stopping,
}

enum HostControlCmd {
    Allow,
    Refuse(oneshot::Sender<()>),
    Stop(oneshot::Sender<()>),
}

struct HostControlInner {
    phase: HostControlPhase,
    ended: bool,
}

struct HostControl {
    inner: std::sync::Mutex<HostControlInner>,
    cmds: mpsc::UnboundedSender<HostControlCmd>,
}

impl HostControl {
    fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<HostControlCmd>) {
        let (cmds, rx) = mpsc::unbounded_channel();
        let control = Arc::new(Self {
            inner: std::sync::Mutex::new(HostControlInner {
                phase: HostControlPhase::Off,
                ended: false,
            }),
            cmds,
        });
        (control, rx)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HostControlInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn begin_answer(&self, allow: bool) -> Result<Option<oneshot::Receiver<()>>, Error> {
        let mut inner = self.lock();
        if inner.ended || inner.phase != HostControlPhase::Requested {
            return Err(Error::Failed(
                "no control request waits for an answer".into(),
            ));
        }
        if allow {
            inner.phase = HostControlPhase::Authorizing;
            if self.cmds.send(HostControlCmd::Allow).is_err() {
                inner.ended = true;
                inner.phase = HostControlPhase::Off;
                return Err(Error::Failed("there is no session".into()));
            }
            Ok(None)
        } else {
            inner.phase = HostControlPhase::Off;
            let (tx, rx) = oneshot::channel();
            if self.cmds.send(HostControlCmd::Refuse(tx)).is_err() {
                inner.ended = true;
                return Err(Error::Failed("there is no session".into()));
            }
            Ok(Some(rx))
        }
    }

    fn begin_stop(&self) -> Option<oneshot::Receiver<()>> {
        let mut inner = self.lock();
        if inner.ended || inner.phase != HostControlPhase::On {
            return None;
        }
        inner.phase = HostControlPhase::Stopping;
        let (tx, rx) = oneshot::channel();
        if self.cmds.send(HostControlCmd::Stop(tx)).is_err() {
            inner.ended = true;
            inner.phase = HostControlPhase::Off;
            return None;
        }
        Some(rx)
    }

    fn set_phase(&self, phase: HostControlPhase) {
        let mut inner = self.lock();
        if !inner.ended {
            inner.phase = phase;
        }
    }

    fn take_requested(&self) -> bool {
        let mut inner = self.lock();
        if !inner.ended && inner.phase == HostControlPhase::Requested {
            inner.phase = HostControlPhase::Off;
            true
        } else {
            false
        }
    }

    fn end_if_active(&self) -> bool {
        let mut inner = self.lock();
        if matches!(
            inner.phase,
            HostControlPhase::On | HostControlPhase::Stopping
        ) {
            inner.phase = HostControlPhase::Off;
            true
        } else {
            false
        }
    }

    fn mark_ended(&self) {
        let mut inner = self.lock();
        inner.ended = true;
        inner.phase = HostControlPhase::Off;
    }
}

struct RemoteControl {
    granted: Option<oneshot::Receiver<Box<dyn InputSink>>>,
    ended: oneshot::Receiver<()>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl RemoteControl {
    async fn close(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

struct HostControlSession<'a> {
    shared: &'a Shared,
    owner: &'a OwnedUniqueName,
    state: Arc<HostControl>,
    cmds: mpsc::UnboundedReceiver<HostControlCmd>,
    portal: &'a mut Option<RemoteControl>,
    /// The shared monitor's place in the layout, once the screen is granted.
    monitor: Arc<OnceLock<Monitor>>,
    is_viewing: bool,
    answer_deadline: Option<Deadline>,
    last_answer: Option<Deadline>,
}

impl HostControlSession<'_> {
    async fn on_requested(&mut self, session: &Session) {
        let now = Deadline::now();
        let cooling = self
            .last_answer
            .is_some_and(|at| now < at + self.shared.lan.control_cooldown);
        if !self.is_viewing || cooling {
            session.send(Notice::ControlRefused);
            return;
        }
        self.state.set_phase(HostControlPhase::Requested);
        self.answer_deadline = Some(now + self.shared.lan.control_answer);
        tell_control(&self.shared.connection, self.owner, "host", "requested").await;
    }

    async fn on_timeout(&mut self, session: &Session) {
        self.answer_deadline = None;
        if self.state.take_requested() {
            self.last_answer = Some(Deadline::now());
            session.send(Notice::ControlRefused);
            tell_control(&self.shared.connection, self.owner, "host", "refused").await;
        }
    }

    async fn on_cmd(&mut self, cmd: HostControlCmd, session: &Session) {
        match cmd {
            HostControlCmd::Allow => {
                self.answer_deadline = None;
                let bus = Arc::clone(&self.shared.lan.screen_bus);
                let (grant, granted) = oneshot::channel();
                let (ended_send, ended) = oneshot::channel();
                let (stop, stopped) = oneshot::channel();
                let task = self.shared.runtime.spawn(portal::remote_desktop(
                    move || bus(),
                    self.monitor.get().copied(),
                    grant,
                    ended_send,
                    stopped,
                ));
                *self.portal = Some(RemoteControl {
                    granted: Some(granted),
                    ended,
                    stop,
                    task,
                });
            }
            HostControlCmd::Refuse(ack) => {
                self.answer_deadline = None;
                self.last_answer = Some(Deadline::now());
                session.send(Notice::ControlRefused);
                tell_control(&self.shared.connection, self.owner, "host", "refused").await;
                let _ = ack.send(());
            }
            HostControlCmd::Stop(ack) => {
                self.close_portal_and_end(session, true).await;
                let _ = ack.send(());
            }
        }
    }

    async fn on_granted(&mut self, sink: Option<Box<dyn InputSink>>, session: &Session) {
        self.last_answer = Some(Deadline::now());
        if let Some(sink) = sink {
            // Before the helper hears of the grant and opens its stream.
            session.set_input_sink(sink);
            if let Some(rc) = self.portal.as_mut() {
                rc.granted = None;
            }
            self.state.set_phase(HostControlPhase::On);
            session.send(Notice::ControlGranted);
            tell_control(&self.shared.connection, self.owner, "host", "granted").await;
        } else {
            if let Some(rc) = self.portal.take() {
                rc.close().await;
            }
            self.state.set_phase(HostControlPhase::Off);
            session.send(Notice::ControlRefused);
            tell_control(&self.shared.connection, self.owner, "host", "refused").await;
        }
    }

    async fn close_portal_and_end(&mut self, session: &Session, send_notice: bool) {
        // What is held is released while the EIS connection is still there.
        session.clear_input_sink();
        if let Some(rc) = self.portal.take() {
            rc.close().await;
        }
        if self.state.end_if_active() {
            if send_notice {
                session.send(Notice::ControlEnded);
            }
            tell_control(&self.shared.connection, self.owner, "host", "ended").await;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelperControlPhase {
    Off,
    Requested,
    On,
    Stopping,
}

enum HelperControlCmd {
    Request(oneshot::Sender<bool>),
    Stop(oneshot::Sender<bool>),
    OpenInput(oneshot::Sender<Result<zbus::OwnedFd, Error>>),
}

struct HelperControlInner {
    phase: HelperControlPhase,
    ended: bool,
}

struct HelperControl {
    inner: std::sync::Mutex<HelperControlInner>,
    cmds: mpsc::UnboundedSender<HelperControlCmd>,
}

impl HelperControl {
    fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<HelperControlCmd>) {
        let (cmds, rx) = mpsc::unbounded_channel();
        let control = Arc::new(Self {
            inner: std::sync::Mutex::new(HelperControlInner {
                phase: HelperControlPhase::Off,
                ended: false,
            }),
            cmds,
        });
        (control, rx)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HelperControlInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn begin_request(&self) -> Result<oneshot::Receiver<bool>, Error> {
        let mut inner = self.lock();
        if inner.ended {
            return Err(Error::Failed("there is no session".into()));
        }
        if inner.phase != HelperControlPhase::Off {
            return Err(Error::Failed("control is already requested or on".into()));
        }
        inner.phase = HelperControlPhase::Requested;
        let (tx, rx) = oneshot::channel();
        if self.cmds.send(HelperControlCmd::Request(tx)).is_err() {
            inner.ended = true;
            inner.phase = HelperControlPhase::Off;
            return Err(Error::Failed("there is no session".into()));
        }
        Ok(rx)
    }

    fn finish_request_failed(&self) {
        let mut inner = self.lock();
        if !inner.ended && inner.phase == HelperControlPhase::Requested {
            inner.phase = HelperControlPhase::Off;
        }
    }

    fn begin_stop(&self) -> Option<oneshot::Receiver<bool>> {
        let mut inner = self.lock();
        if inner.ended || inner.phase != HelperControlPhase::On {
            return None;
        }
        inner.phase = HelperControlPhase::Stopping;
        let (tx, rx) = oneshot::channel();
        if self.cmds.send(HelperControlCmd::Stop(tx)).is_err() {
            inner.ended = true;
            inner.phase = HelperControlPhase::Off;
            return None;
        }
        Some(rx)
    }

    fn open_input(&self) -> Result<oneshot::Receiver<Result<zbus::OwnedFd, Error>>, Error> {
        let (tx, rx) = oneshot::channel();
        if self.cmds.send(HelperControlCmd::OpenInput(tx)).is_err() {
            return Err(Error::Failed("there is no session".into()));
        }
        Ok(rx)
    }

    fn is_on(&self) -> bool {
        self.lock().phase == HelperControlPhase::On
    }

    fn set_phase(&self, phase: HelperControlPhase) {
        let mut inner = self.lock();
        if !inner.ended {
            inner.phase = phase;
        }
    }

    fn mark_ended(&self) {
        let mut inner = self.lock();
        inner.ended = true;
        inner.phase = HelperControlPhase::Off;
    }
}

struct HelperControlSession<'a> {
    connection: &'a zbus::Connection,
    owner: &'a OwnedUniqueName,
    state: Arc<HelperControl>,
    cmds: mpsc::UnboundedReceiver<HelperControlCmd>,
    /// Carries this grant's input, from `OpenInput` until control ends, also
    /// once it has returned. Dropping it aborts the task.
    input: &'a mut Option<JoinSet<()>>,
}

/// Closes this grant's pipe and drops its sender.
async fn close_input(input: &mut Option<JoinSet<()>>) {
    if let Some(mut input) = input.take() {
        input.shutdown().await;
    }
}

impl HelperControlSession<'_> {
    /// Makes the pipe of this grant's input, and returns its write end.
    fn open_input(&mut self, session: &Session) -> Result<zbus::OwnedFd, Error> {
        if !self.state.is_on() {
            return Err(Error::Failed("control is not on".into()));
        }
        if self.input.is_some() {
            return Err(Error::Failed("the input is already open".into()));
        }
        let failed = |error| Error::Failed(format!("no pipe: {error}"));
        let (write, read) = pipe::pipe().map_err(failed)?;
        let write = write.into_blocking_fd().map_err(failed)?;
        let state = Arc::clone(&self.state);
        let mut input = JoinSet::new();
        input.spawn(carry_input(read, session.input_opening(), state));
        *self.input = Some(input);
        Ok(write.into())
    }

    async fn on_cmd(&mut self, cmd: HelperControlCmd, session: &Session) {
        match cmd {
            HelperControlCmd::Request(ack) => {
                let ok = session.send(Notice::ControlRequest);
                let _ = ack.send(ok);
            }
            HelperControlCmd::Stop(ack) => {
                close_input(self.input).await;
                let ok = session.send(Notice::ControlStop);
                let _ = ack.send(ok);
            }
            HelperControlCmd::OpenInput(reply) => {
                let _ = reply.send(self.open_input(session));
            }
        }
    }

    async fn on_event(&mut self, event: SessionEvent) {
        let (phase, name) = match event {
            SessionEvent::ControlGranted => (HelperControlPhase::On, "granted"),
            SessionEvent::ControlRefused => (HelperControlPhase::Off, "refused"),
            SessionEvent::ControlEnded => (HelperControlPhase::Off, "ended"),
            _ => return,
        };
        // A new grant has no pipe yet, and any other answer ends the old one,
        // before the caller hears of it.
        close_input(self.input).await;
        self.state.set_phase(phase);
        tell_control(self.connection, self.owner, "helper", name).await;
    }
}

enum ControlSide<'a> {
    Host(&'a mut HostControlSession<'a>),
    Helper(&'a mut HelperControlSession<'a>),
}

/// Encodes the screen the portal grants into `frames`, and says so on
/// `viewing`. It returns, with why, only if that fails; dropped, it sets the
/// pipeline to Null and closes the PipeWire remote.
async fn show(
    granted: oneshot::Receiver<Grant>,
    frames: FrameSender,
    source: Arc<Source>,
    viewing: oneshot::Sender<()>,
) -> &'static str {
    let Ok(grant) = granted.await else {
        return std::future::pending().await;
    };
    // Declared before the encoder, so that it is closed after the pipeline.
    let remote = grant.remote;
    let started = async {
        let source = source(remote.as_raw_fd(), grant.node)?;
        Encoder::start(source, frames).await
    };
    let failed = match started.await {
        Ok(mut encoder) => {
            let _ = viewing.send(());
            encoder.ended().await.err()
        }
        Err(error) => Some(error),
    };
    match failed {
        // The session is over, and says why itself.
        None | Some(EncodeError::SessionOver) => std::future::pending().await,
        Some(error) => {
            eprintln!("tuna-assisted: {error}");
            match error {
                EncodeError::Unavailable(_) => "no-video",
                _ => "video",
            }
        }
    }
}

enum PortalEvent {
    Granted(Option<Box<dyn InputSink>>),
    Ended,
}

async fn next_portal(portal: Option<&mut Option<RemoteControl>>) -> PortalEvent {
    match portal.and_then(|p| p.as_mut()) {
        Some(rc) => match rc.granted.as_mut() {
            Some(granted) => PortalEvent::Granted(granted.await.ok()),
            None => {
                let _ = (&mut rc.ended).await;
                PortalEvent::Ended
            }
        },
        None => std::future::pending().await,
    }
}

async fn recv_opt<T>(rx: Option<&mut mpsc::UnboundedReceiver<T>>) -> T {
    match rx {
        Some(rx) => match rx.recv().await {
            Some(value) => value,
            None => std::future::pending().await,
        },
        None => std::future::pending().await,
    }
}

/// Holds `session` until this side's caller, the peer, a limit, `answer` or
/// its `screen` ends it. Returns why. The session may still be closing: see
/// [`Session::closed`].
async fn keep(
    session: &mut Session,
    say: &mut watch::Receiver<Say>,
    mut answer: Option<Deadline>,
    screen: Option<&mut Screen>,
    mut control: Option<ControlSide<'_>>,
) -> &'static str {
    let (mut allow, mut ended, mut viewing, mut picture) = match screen {
        Some(screen) => (
            Some(&mut screen.allow),
            Some(&mut screen.ended),
            Some(&mut screen.viewing),
            Some(&mut screen.picture),
        ),
        None => (None, None, None, None),
    };
    loop {
        let waiting = answer.is_some();
        let due = answer.unwrap_or_else(Deadline::now);
        let (control_waiting, control_due) = match &control {
            Some(ControlSide::Host(host)) => (
                host.answer_deadline.is_some(),
                host.answer_deadline.unwrap_or_else(Deadline::now),
            ),
            _ => (false, Deadline::now()),
        };
        let said = async {
            let wanted = move |said: &Say| match said {
                Say::End(_) => true,
                Say::Allow => waiting,
                Say::Nothing => false,
            };
            say.wait_for(wanted).await.map_or(Say::End("ended"), |s| *s)
        };
        let withdrawn = async {
            match ended.as_mut() {
                // It is gone only if its task failed.
                Some(ended) => (&mut **ended).await.unwrap_or("portal"),
                None => std::future::pending().await,
            }
        };
        let started = async {
            match viewing.as_mut() {
                Some(viewing) => (&mut **viewing).await.is_ok(),
                None => std::future::pending().await,
            }
        };
        let failed = async {
            match picture.as_mut() {
                Some(picture) => picture.as_mut().await,
                None => std::future::pending().await,
            }
        };
        let (host_portal, host_cmds, helper_cmds) = match control.as_mut() {
            Some(ControlSide::Host(host)) => (Some(&mut *host.portal), Some(&mut host.cmds), None),
            Some(ControlSide::Helper(helper)) => (None, None, Some(&mut helper.cmds)),
            None => (None, None, None),
        };
        let portal_event = next_portal(host_portal);
        let host_cmd = recv_opt(host_cmds);
        let helper_cmd = recv_opt(helper_cmds);
        tokio::select! {
            // The deadline first: a late answer is not taken.
            biased;
            () = sleep_until(due), if waiting => {
                session.end();
                return "no-answer";
            }
            why = withdrawn => {
                session.end();
                return why;
            }
            said = said => match said {
                Say::End(why) => {
                    session.end();
                    return why;
                }
                Say::Allow | Say::Nothing => {
                    answer = None;
                    if let Some(allow) = allow.as_mut().and_then(|allow| allow.take()) {
                        // It fails only if the screen side has ended.
                        let _ = allow.send(());
                    }
                }
            },
            started = started => {
                viewing = None;
                if started {
                    // False only once the session is over.
                    session.send(Notice::Viewing);
                    if let Some(ControlSide::Host(host)) = control.as_mut() {
                        host.is_viewing = true;
                    }
                }
            }
            why = failed => {
                let account = async {
                    match ended {
                        Some(ended) => timeout(ACCOUNT, ended).await.ok()?.ok(),
                        None => None,
                    }
                };
                let why = account.await.unwrap_or(why);
                session.end();
                return why;
            }
            () = sleep_until(control_due), if control_waiting => {
                if let Some(ControlSide::Host(host)) = control.as_mut() {
                    host.on_timeout(session).await;
                }
            }
            event = portal_event => {
                if let Some(ControlSide::Host(host)) = control.as_mut() {
                    match event {
                        PortalEvent::Granted(sink) => host.on_granted(sink, session).await,
                        PortalEvent::Ended => host.close_portal_and_end(session, true).await,
                    }
                }
            }
            cmd = host_cmd => {
                if let Some(ControlSide::Host(host)) = control.as_mut() {
                    host.on_cmd(cmd, session).await;
                }
            }
            cmd = helper_cmd => {
                if let Some(ControlSide::Helper(helper)) = control.as_mut() {
                    helper.on_cmd(cmd, session).await;
                }
            }
            event = session.event() => match event {
                SessionEvent::Ended(end) => return reason(end),
                SessionEvent::ControlRequested => {
                    if let Some(ControlSide::Host(host)) = control.as_mut() {
                        host.on_requested(session).await;
                    }
                }
                SessionEvent::ControlStopped | SessionEvent::ControlOverrun => {
                    if let Some(ControlSide::Host(host)) = control.as_mut() {
                        // `session` already sent `Notice::ControlEnded`.
                        host.close_portal_and_end(session, false).await;
                    }
                }
                SessionEvent::ControlGranted
                | SessionEvent::ControlRefused
                | SessionEvent::ControlEnded => {
                    if let Some(ControlSide::Helper(helper)) = control.as_mut() {
                        helper.on_event(event).await;
                    }
                }
                SessionEvent::Viewing | SessionEvent::Keyframe => {}
            }
        }
    }
}

/// How an end that this side's caller did not ask for is named.
fn reason(end: SessionEnd) -> &'static str {
    let cause = match end {
        SessionEnd::There(Cause::Stopped) => return "ended-by-peer",
        SessionEnd::Here(cause) | SessionEnd::There(cause) => cause,
    };
    match cause {
        Cause::Stopped => "ended",
        Cause::Silence => "silence",
        Cause::Lifetime => "lifetime",
        Cause::Protocol => "protocol",
        Cause::Flood => "flood",
        Cause::Lost => "lost",
        Cause::OffSubnet => "off-subnet",
    }
}

/// The last invitation and whose it is.
struct Slot {
    id: u64,
    owner: OwnedUniqueName,
    status: Status,
    /// Dropped to cancel the invitation.
    cancel: Option<oneshot::Sender<()>>,
    /// How the invitation ended, set as soon as the host is done with it. A
    /// pairing has no Matrix ID yet.
    ran: watch::Receiver<Option<Status>>,
    /// To the session, once the invitation is claimed.
    say: Control,
    /// Control state of the host's session.
    control: Arc<HostControl>,
    /// Runs the invitation, then waits for the owner to leave.
    task: Option<JoinHandle<()>>,
}

impl Slot {
    /// Cancels the invitation and returns how it ended, once helpers in a run
    /// have been refused and the announcement has stopped. One already claimed
    /// stays so.
    async fn cancel(&mut self) -> Status {
        self.cancel = None;
        let ran = self.ran.wait_for(Option::is_some).await;
        // It fails only if the task is gone.
        ran.ok()
            .and_then(|status| status.clone())
            .unwrap_or(Status::Failed)
    }

    /// Whether the invitation was claimed and its session is not over.
    fn live(&self) -> bool {
        matches!(*self.ran.borrow(), Some(Status::Paired { .. })) && !self.say.is_closed()
    }

    /// Ends the task, which is to have no run or session left.
    async fn end(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

/// A search for hosts and whose it is.
struct Browsing {
    id: u64,
    owner: OwnedUniqueName,
    hosts: Vec<FoundHost>,
    /// The write end of `OpenFrames`' pipe, until a session takes it.
    frames: Option<pipe::Sender>,
    /// Reads discovery's events, then waits for the owner to leave.
    task: Option<JoinHandle<()>>,
}

/// A pairing run and then its session, and whose they are.
struct Pairing {
    owner: OwnedUniqueName,
    say: Control,
    control: Arc<HelperControl>,
    /// Set once the run has paired: there is a session from then on.
    paired: Arc<AtomicBool>,
}

impl Pairing {
    fn live(&self) -> bool {
        self.paired.load(Ordering::SeqCst) && !self.say.is_closed()
    }
}

/// Returns once a run or session that was told to end is over, and so has told
/// the peer.
async fn over(run: Option<Control>) {
    if let Some(run) = run {
        run.closed().await;
    }
}

#[derive(Default)]
struct Slots {
    last: u64,
    slot: Option<Slot>,
    browsing: Option<Browsing>,
    /// The latest pairing. It can outlast its search, while it ends.
    pairing: Option<Pairing>,
}

impl Slots {
    /// The slot of invitation `id`, if no other has taken its place.
    fn of(&mut self, id: u64) -> Option<&mut Slot> {
        self.slot.as_mut().filter(|slot| slot.id == id)
    }

    fn owned_by(&mut self, header: &Header<'_>) -> Result<&mut Slot, Error> {
        self.slot
            .as_mut()
            .filter(|slot| header.sender().is_some_and(|s| *s == slot.owner.as_ref()))
            .ok_or_else(|| Error::AccessDenied("you have no invitation".into()))
    }

    /// Browsing number `id`, if it has not ended.
    fn browsing_of(&mut self, id: u64) -> Option<&mut Browsing> {
        self.browsing.as_mut().filter(|browsing| browsing.id == id)
    }

    fn end_browsing(&mut self, id: u64) {
        if self.browsing_of(id).is_some() {
            self.browsing = None;
        }
    }

    /// Ends the search, if any, and tells its pairing and session to end. The
    /// caller is to wait for what is returned with [`over`], after giving the
    /// lock up.
    async fn stop_search(&mut self) -> Option<Control> {
        if let Some(task) = self.browsing.take().and_then(|b| b.task) {
            task.abort();
            let _ = task.await;
        }
        let run = self.pairing.as_ref().map(|pairing| pairing.say.clone());
        if let Some(run) = &run {
            run.send_replace(Say::End("ended"));
        }
        run
    }

    fn browsed_by(&mut self, header: &Header<'_>) -> Result<&mut Browsing, Error> {
        self.browsing
            .as_mut()
            .filter(|b| header.sender().is_some_and(|s| *s == b.owner.as_ref()))
            .ok_or_else(|| Error::AccessDenied("you are not browsing".into()))
    }
}

struct Shared {
    connection: zbus::Connection,
    /// The interface's methods run on zbus's own executor; iroh needs tokio.
    runtime: Handle,
    lan: Lan,
    slots: Mutex<Slots>,
}

/// The invitation code on its way to the caller, wiped when dropped.
struct Code(Zeroizing<String>);

impl Serialize for Code {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl zbus::zvariant::Type for Code {
    const SIGNATURE: &'static zbus::Signature = <str as zbus::zvariant::Type>::SIGNATURE;
}

/// The code as the helper typed it, wiped when dropped.
struct TypedCode(Zeroizing<String>);

impl<'de> Deserialize<'de> for TypedCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|text| Self(Zeroizing::new(text)))
    }
}

impl zbus::zvariant::Type for TypedCode {
    const SIGNATURE: &'static zbus::Signature = <str as zbus::zvariant::Type>::SIGNATURE;
}

type Started = Result<(Code, String), Error>;

/// A host's id, label and contested flag, as D-Bus gives them.
type Listed = (String, String, bool);

fn host_id(host: &FoundHost) -> String {
    host.endpoint_key()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn listed(hosts: &[FoundHost]) -> Vec<Listed> {
    hosts
        .iter()
        .map(|host| (host_id(host), host.label(), host.is_contested()))
        .collect()
}

fn caller(header: &Header<'_>) -> Result<OwnedUniqueName, Error> {
    let sender = header
        .sender()
        .ok_or_else(|| Error::AccessDenied("the caller has no name".into()))?;
    Ok(sender.to_owned().into())
}

struct Assist1 {
    shared: Arc<Shared>,
}

#[zbus::interface(name = "org.tunaos.Assist1")]
impl Assist1 {
    async fn start_invitation(
        &self,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(Code, String), Error> {
        let owner = caller(&header)?;
        let (reply, started) = oneshot::channel();
        {
            let mut slots = self.shared.slots.lock().await;
            if let Some(slot) = &mut slots.slot {
                if slot.status == Status::Waiting {
                    return Err(Error::Busy("an invitation is already waiting".into()));
                }
                if slot.live() {
                    return Err(Error::Busy("a session is live".into()));
                }
                slot.end().await;
            }
            slots.last += 1;
            let id = slots.last;
            let (cancel, cancelled) = oneshot::channel();
            let (ran_send, ran) = watch::channel(None);
            let (say, said) = watch::channel(Say::Nothing);
            let (control, control_cmds) = HostControl::new();
            let task = invitation(
                Arc::clone(&self.shared),
                id,
                owner.clone(),
                reply,
                cancelled,
                InvitationStatus {
                    ran: ran_send,
                    said,
                },
                HostControlChannel {
                    control: Arc::clone(&control),
                    cmds: control_cmds,
                },
            );
            slots.slot = Some(Slot {
                id,
                owner,
                status: Status::Waiting,
                cancel: Some(cancel),
                ran,
                say,
                control,
                task: Some(self.shared.runtime.spawn(task)),
            });
        }
        started
            .await
            .unwrap_or_else(|_| Err(Error::Failed("the invitation was cancelled".into())))
    }

    async fn cancel_invitation(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(), Error> {
        let owner = {
            let mut slots = self.shared.slots.lock().await;
            let slot = slots.owned_by(&header)?;
            if slot.status != Status::Waiting {
                return Ok(());
            }
            // Stopped before the lock is given up, so that no other
            // invitation is announced beside this one.
            let ended = slot.cancel().await;
            if matches!(ended, Status::Paired { .. }) {
                // Claimed first. The task goes on to report it.
                return Ok(());
            }
            slot.end().await;
            slot.status = Status::Cancelled;
            slot.owner.clone()
        };
        tell(connection, &owner, &Status::Cancelled).await;
        Ok(())
    }

    async fn get_state(
        &self,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(String, String, String), Error> {
        let mut slots = self.shared.slots.lock().await;
        let (state, peer, user_id) = slots.owned_by(&header)?.status.fields();
        Ok((state.into(), peer.into(), user_id.into()))
    }

    async fn allow(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let mut slots = self.shared.slots.lock().await;
        let slot = slots.owned_by(&header)?;
        let reported = matches!(slot.status, Status::Paired { .. });
        if !reported || !slot.live() || *slot.say.borrow() != Say::Nothing {
            return Err(Error::Failed("no session waits for an answer".into()));
        }
        slot.say.send_replace(Say::Allow);
        Ok(())
    }

    async fn refuse(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let say = {
            let mut slots = self.shared.slots.lock().await;
            let slot = slots.owned_by(&header)?;
            if !slot.live() || *slot.say.borrow() != Say::Nothing {
                return Err(Error::Failed("no session waits for an answer".into()));
            }
            slot.say.send_replace(Say::End("refused"));
            slot.say.clone()
        };
        say.closed().await;
        Ok(())
    }

    async fn request_control(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let owner = caller(&header)?;
        let (control, ack) = {
            let slots = self.shared.slots.lock().await;
            let helped = slots.pairing.as_ref().filter(|p| p.owner == owner);
            let browsing = slots.browsing.as_ref().filter(|b| b.owner == owner);
            if helped.is_none() && browsing.is_none() {
                return Err(Error::AccessDenied("you have no session".into()));
            }
            let Some(pairing) = helped.filter(|p| p.live()) else {
                return Err(Error::Failed("there is no session".into()));
            };
            let ack = pairing.control.begin_request()?;
            (Arc::clone(&pairing.control), ack)
        };
        if ack.await.unwrap_or(false) {
            Ok(())
        } else {
            control.finish_request_failed();
            Err(Error::Failed("there is no session".into()))
        }
    }

    async fn answer_control(
        &self,
        allow: bool,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        let ack = {
            let mut slots = self.shared.slots.lock().await;
            let slot = slots.owned_by(&header)?;
            if !slot.live() {
                return Err(Error::Failed("there is no session".into()));
            }
            slot.control.begin_answer(allow)?
        };
        if let Some(ack) = ack {
            let _ = ack.await;
        }
        Ok(())
    }

    async fn stop_control(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let owner = caller(&header)?;
        enum Stop {
            Host(oneshot::Receiver<()>),
            Helper(oneshot::Receiver<bool>),
        }
        let mut stops = Vec::new();
        {
            let slots = self.shared.slots.lock().await;
            let hosted = slots.slot.as_ref().filter(|slot| slot.owner == owner);
            let helped = slots.pairing.as_ref().filter(|p| p.owner == owner);
            let browsing = slots.browsing.as_ref().filter(|b| b.owner == owner);
            if hosted.is_none() && helped.is_none() && browsing.is_none() {
                return Err(Error::AccessDenied("you have no session".into()));
            }
            let mut had_live = false;
            if let Some(slot) = hosted.filter(|s| s.live()) {
                had_live = true;
                if let Some(rx) = slot.control.begin_stop() {
                    stops.push(Stop::Host(rx));
                }
            }
            if let Some(pairing) = helped.filter(|p| p.live()) {
                had_live = true;
                if let Some(rx) = pairing.control.begin_stop() {
                    stops.push(Stop::Helper(rx));
                }
            }
            if !had_live {
                return Err(Error::Failed("there is no session".into()));
            }
            if stops.is_empty() {
                return Err(Error::Failed("control is not on".into()));
            }
        }
        for stop in stops {
            match stop {
                Stop::Host(rx) => {
                    let _ = rx.await;
                }
                Stop::Helper(rx) => {
                    let _ = rx.await;
                }
            }
        }
        Ok(())
    }

    async fn end(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let owner = caller(&header)?;
        let mut live = Vec::new();
        {
            let slots = self.shared.slots.lock().await;
            let hosted = slots.slot.as_ref().filter(|slot| slot.owner == owner);
            let helped = slots.pairing.as_ref().filter(|p| p.owner == owner);
            let browsing = slots.browsing.as_ref().filter(|b| b.owner == owner);
            if hosted.is_none() && helped.is_none() && browsing.is_none() {
                return Err(Error::AccessDenied("you have no session".into()));
            }
            let claimed = |slot: &Slot| matches!(*slot.ran.borrow(), Some(Status::Paired { .. }));
            let had_one = hosted.is_some_and(claimed)
                || helped.is_some_and(|p| p.paired.load(Ordering::SeqCst));
            if !had_one {
                return Err(Error::Failed("there is no session".into()));
            }
            live.extend(hosted.filter(|slot| slot.live()).map(|s| s.say.clone()));
            live.extend(helped.filter(|p| p.live()).map(|p| p.say.clone()));
        }
        for say in &live {
            say.send_replace(Say::End("ended"));
        }
        for say in live {
            say.closed().await;
        }
        Ok(())
    }

    async fn start_browsing(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let owner = caller(&header)?;
        let (reply, started) = oneshot::channel();
        {
            let mut slots = self.shared.slots.lock().await;
            if slots.browsing.is_some() {
                return Err(Error::Busy("a search is already on".into()));
            }
            slots.last += 1;
            let id = slots.last;
            let task = browsing(Arc::clone(&self.shared), id, owner.clone(), reply);
            slots.browsing = Some(Browsing {
                id,
                owner,
                hosts: Vec::new(),
                frames: None,
                task: Some(self.shared.runtime.spawn(task)),
            });
        }
        started
            .await
            .unwrap_or_else(|_| Err(Error::Failed("the search was stopped".into())))
    }

    async fn stop_browsing(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let run = {
            let mut slots = self.shared.slots.lock().await;
            slots.browsed_by(&header)?;
            // The search is stopped before the lock is given up, so that no
            // other runs beside it. `Pair` is Busy until the pairing is over.
            slots.stop_search().await
        };
        over(run).await;
        Ok(())
    }

    async fn list_hosts(&self, #[zbus(header)] header: Header<'_>) -> Result<Vec<Listed>, Error> {
        let mut slots = self.shared.slots.lock().await;
        Ok(listed(&slots.browsed_by(&header)?.hosts))
    }

    async fn open_frames(
        &self,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<zbus::OwnedFd, Error> {
        let mut slots = self.shared.slots.lock().await;
        slots.browsed_by(&header)?;
        if slots.pairing.as_ref().is_some_and(|p| !p.say.is_closed()) {
            return Err(Error::Failed(
                "a pairing is running or its session is live".into(),
            ));
        }
        let browsing = slots.browsed_by(&header)?;
        if browsing.frames.is_some() {
            return Err(Error::Failed("the frames are already open".into()));
        }
        // The pipe is registered with tokio, and this is not its executor.
        let _runtime = self.shared.runtime.enter();
        let failed = |error| Error::Failed(format!("no pipe: {error}"));
        let (write, read) = pipe::pipe().map_err(failed)?;
        let read = read.into_blocking_fd().map_err(failed)?;
        browsing.frames = Some(write);
        Ok(read.into())
    }

    async fn pair(
        &self,
        id: String,
        code: TypedCode,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(String, String), Error> {
        let run = {
            let mut slots = self.shared.slots.lock().await;
            slots.browsed_by(&header)?;
            if slots.pairing.as_ref().is_some_and(|p| !p.say.is_closed()) {
                return Err(Error::Busy(
                    "a pairing is running or its session is live".into(),
                ));
            }
            let host = slots
                .browsed_by(&header)?
                .hosts
                .iter()
                .find(|host| host_id(host) == id)
                .cloned()
                .ok_or_else(|| Error::UnknownHost("no listed host has this id".into()))?;
            let code: InvitationCode = code
                .0
                .parse()
                .map_err(|_| Error::InvalidCode("this is not an invitation code".into()))?;
            let owner = caller(&header)?;
            let search = slots.browsed_by(&header)?.id;
            let (say, said) = watch::channel(Say::Nothing);
            let (control, control_cmds) = HelperControl::new();
            let paired = Arc::new(AtomicBool::new(false));
            slots.pairing = Some(Pairing {
                owner: owner.clone(),
                say,
                control: Arc::clone(&control),
                paired: Arc::clone(&paired),
            });
            let (reply, run) = oneshot::channel();
            let run_of = Run {
                search,
                owner,
                host,
                code,
                paired,
                control,
                control_cmds,
            };
            self.shared
                .runtime
                .spawn(one_run(Arc::clone(&self.shared), run_of, said, reply));
            run
        };
        run.await.unwrap_or_else(|_| Err(not_paired()))
    }

    async fn open_input(&self, #[zbus(header)] header: Header<'_>) -> Result<zbus::OwnedFd, Error> {
        let owner = caller(&header)?;
        let reply = {
            let slots = self.shared.slots.lock().await;
            let helped = slots.pairing.as_ref().filter(|p| p.owner == owner);
            let browsing = slots.browsing.as_ref().filter(|b| b.owner == owner);
            if helped.is_none() && browsing.is_none() {
                return Err(Error::AccessDenied("you have no session".into()));
            }
            let Some(pairing) = helped.filter(|p| p.live()) else {
                return Err(Error::Failed("there is no session".into()));
            };
            pairing.control.open_input()?
        };
        reply
            .await
            .unwrap_or_else(|_| Err(Error::Failed("there is no session".into())))
    }

    #[zbus(signal)]
    async fn hosts_changed(emitter: &SignalEmitter<'_>, hosts: &[Listed]) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn state_changed(
        emitter: &SignalEmitter<'_>,
        state: &str,
        peer_key: &str,
        user_id: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn session_ended(
        emitter: &SignalEmitter<'_>,
        side: &str,
        reason: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn control_changed(
        emitter: &SignalEmitter<'_>,
        side: &str,
        state: &str,
    ) -> zbus::Result<()>;
}

/// Signals to `owner` alone.
fn to<'a>(
    connection: &'a zbus::Connection,
    owner: &'a OwnedUniqueName,
) -> Option<SignalEmitter<'a>> {
    let emitter = SignalEmitter::new(connection, OBJECT_PATH).ok()?;
    Some(emitter.set_destination(BusName::Unique(owner.as_ref())))
}

/// Sends `StateChanged` to `owner` alone.
async fn tell(connection: &zbus::Connection, owner: &OwnedUniqueName, status: &Status) {
    let (state, peer, user_id) = status.fields();
    let Some(emitter) = to(connection, owner) else {
        return;
    };
    // It fails only when the connection is gone, and the service with it.
    let _ = Assist1::state_changed(&emitter, state, peer, user_id).await;
}

/// Sends `SessionEnded` to `owner` alone.
async fn tell_ended(connection: &zbus::Connection, owner: &OwnedUniqueName, side: &str, why: &str) {
    let Some(emitter) = to(connection, owner) else {
        return;
    };
    // It fails only when the connection is gone.
    let _ = Assist1::session_ended(&emitter, side, why).await;
}

/// Sends `ControlChanged` to `owner` alone.
async fn tell_control(
    connection: &zbus::Connection,
    owner: &OwnedUniqueName,
    side: &str,
    state: &str,
) {
    let Some(emitter) = to(connection, owner) else {
        return;
    };
    let _ = Assist1::control_changed(&emitter, side, state).await;
}

/// Returns once `owner` has left the bus, or that can no longer be watched.
async fn left(connection: &zbus::Connection, owner: &OwnedUniqueName) {
    let watch = async {
        let bus = zbus::fdo::DBusProxy::new(connection).await?;
        let mut changes = bus
            .receive_name_owner_changed_with_args(&[(0, owner.as_str())])
            .await?;
        // After subscribing, so that leaving cannot fall in between.
        if bus.name_has_owner(BusName::Unique(owner.as_ref())).await? {
            // A unique name changes owner once: when it leaves.
            changes.next().await;
        }
        zbus::Result::Ok(())
    };
    let _ = watch.await;
}

/// The live status channels for one invitation: the sender reporting its
/// status and the receiver carrying what the helper said.
struct InvitationStatus {
    ran: watch::Sender<Option<Status>>,
    said: watch::Receiver<Say>,
}

/// The host-side control channel for one invitation: the shared control
/// state plus the commands the helper's answers arrive on.
struct HostControlChannel {
    control: Arc<HostControl>,
    cmds: mpsc::UnboundedReceiver<HostControlCmd>,
}

/// One invitation, from its start until its caller leaves the bus.
async fn invitation(
    shared: Arc<Shared>,
    id: u64,
    owner: OwnedUniqueName,
    reply: oneshot::Sender<Started>,
    cancelled: oneshot::Receiver<()>,
    status: InvitationStatus,
    control: HostControlChannel,
) {
    let InvitationStatus { ran, said } = status;
    let HostControlChannel {
        control,
        cmds: control_cmds,
    } = control;
    {
        let mut left = pin!(left(&shared.connection, &owner));
        let (leave, gone) = watch::channel(false);
        let mut serve = pin!(async {
            let mut stop = pin!({
                let mut gone = gone.clone();
                async move {
                    tokio::select! {
                        _ = cancelled => {}
                        _ = gone.wait_for(|gone| *gone) => {}
                    }
                }
            });
            let opened = tokio::select! {
                biased;
                () = &mut stop => Err(Error::Failed("the invitation was cancelled".into())),
                opened = open(&shared) => opened,
            };
            let (code, label, host) = match opened {
                Ok(opened) => opened,
                Err(error) => {
                    ran.send_replace(Some(Status::Failed));
                    // Freed before the answer, so that trying again is not
                    // refused.
                    if let Some(slot) = shared.slots.lock().await.of(id) {
                        slot.status = Status::Failed;
                    }
                    let _ = reply.send(Err(error));
                    return;
                }
            };
            let _ = reply.send(Ok((code, label)));
            // What goes wrong with one helper's run is not reported: the
            // invitation goes on waiting.
            let timing = shared.lan.timing;
            let status = match host.run_session_until(stop, timing, |_| {}).await {
                Ok((paired, session)) => {
                    let peer = paired.peer().to_hex();
                    ran.send_replace(Some(Status::Paired {
                        peer: peer.clone(),
                        user_id: String::new(),
                    }));
                    let caller = Caller {
                        shared: &shared,
                        id,
                        owner: &owner,
                    };
                    caller
                        .hold(session, peer, said, gone.clone(), control, control_cmds)
                        .await;
                    return;
                }
                Err(HostError::Ended(EndReason::Expired)) => Status::Expired,
                Err(HostError::Ended(EndReason::TooManyWrongCodes)) => Status::TooManyAttempts,
                Err(HostError::Ended(EndReason::Cancelled)) => Status::Cancelled,
                Err(_) => Status::Failed,
            };
            // There is no session.
            drop(said);
            ran.send_replace(Some(status.clone()));
            match shared.slots.lock().await.of(id) {
                Some(slot) => slot.status = status.clone(),
                None => return,
            }
            tell(&shared.connection, &owner, &status).await;
        });
        tokio::select! {
            biased;
            // The run is finished, not dropped: its helpers are refused.
            () = &mut left => {
                leave.send_replace(true);
                serve.await;
            }
            // The invitation is over; its state is the caller's until it
            // leaves.
            () = &mut serve => left.await,
        }
    }
    // The host is gone by now, so another invitation may take its place.
    let mut slots = shared.slots.lock().await;
    if slots.of(id).is_some() {
        slots.slot = None;
    }
}

/// Runs `kept` and `report` together, and returns what `kept` did once both
/// are done.
async fn together<T>(kept: impl Future<Output = T>, report: impl Future<Output = ()>) -> T {
    let mut kept = pin!(kept);
    let mut report = pin!(report);
    tokio::select! {
        ended = &mut kept => {
            report.await;
            ended
        }
        () = &mut report => kept.await,
    }
}

/// The caller of invitation `id`.
struct Caller<'a> {
    shared: &'a Shared,
    id: u64,
    owner: &'a OwnedUniqueName,
}

impl Caller<'_> {
    /// Reports the pairing with `peer`, and holds its session until it ends.
    /// `gone` is set when the caller has left the bus.
    async fn hold(
        &self,
        mut session: Session,
        peer: String,
        mut said: watch::Receiver<Say>,
        mut gone: watch::Receiver<bool>,
        control: Arc<HostControl>,
        control_cmds: mpsc::UnboundedReceiver<HostControlCmd>,
    ) {
        let answer = Some(session.started() + self.shared.lan.answer);
        let (allow, allowed) = oneshot::channel();
        let (ended_send, ended) = oneshot::channel();
        let (grant, granted) = oneshot::channel();
        let (viewing_send, viewing) = oneshot::channel();
        // Dropped to withdraw the screen, also if this task is aborted.
        let (stop, stopped) = oneshot::channel();
        let bus = Arc::clone(&self.shared.lan.screen_bus);
        let monitor = Arc::new(OnceLock::new());
        let withdrawal = self.shared.runtime.spawn(portal::screen(
            move || bus(),
            allowed,
            grant,
            ended_send,
            Arc::clone(&monitor),
            stopped,
        ));
        // A host's session has one; without it nothing is sent.
        let picture: Pin<Box<dyn Future<Output = &'static str> + Send>> =
            match session.frame_sender() {
                Some(frames) => {
                    let source = Arc::clone(&self.shared.lan.source);
                    Box::pin(show(granted, frames, source, viewing_send))
                }
                None => Box::pin(std::future::pending()),
            };
        let mut screen = Screen {
            allow: Some(allow),
            ended,
            viewing,
            picture,
        };
        // The lookup neither holds up the session nor extends the deadline,
        // and is given up when the session is over, whoever ended it.
        let (over, cut) = oneshot::channel::<()>();
        let mut lookup_said = said.clone();
        let mut lookup_gone = gone.clone();
        let report = async {
            let user_id = tokio::select! {
                found = verified_user(&self.shared.connection, &peer) => found,
                // The session is over, or nobody is left to tell.
                _ = cut => String::new(),
                _ = ending(&mut lookup_said) => String::new(),
                _ = lookup_gone.wait_for(|gone| *gone) => String::new(),
            };
            let status = Status::Paired {
                peer: peer.clone(),
                user_id,
            };
            if let Some(slot) = self.shared.slots.lock().await.of(self.id) {
                slot.status = status.clone();
                tell(&self.shared.connection, self.owner, &status).await;
            }
            // A receiver held on would look like a live session.
            drop(lookup_said);
        };
        let mut remote_control = None;
        let kept = async {
            let mut host_control = HostControlSession {
                shared: self.shared,
                owner: self.owner,
                state: Arc::clone(&control),
                cmds: control_cmds,
                portal: &mut remote_control,
                monitor,
                is_viewing: false,
                answer_deadline: None,
                last_answer: None,
            };
            let why = tokio::select! {
                biased;
                _ = gone.wait_for(|gone| *gone) => None,
                why = keep(
                    &mut session,
                    &mut said,
                    answer,
                    Some(&mut screen),
                    Some(ControlSide::Host(&mut host_control)),
                ) => Some(why),
            };
            // The pipeline stops and the PipeWire remote closes here.
            screen.picture = Box::pin(std::future::pending());
            drop(over);
            why
        };
        // The end is told after the pairing it ends.
        let why = together(kept, report).await;
        control.mark_ended();
        if why.is_none() {
            session.end();
        }
        // Before the end is told, and before `said` shows it over.
        drop(stop);
        let _ = withdrawal.await;
        if let Some(rc) = remote_control.take() {
            session.clear_input_sink();
            rc.close().await;
        }
        // With no reason, the caller has left, so nobody is told.
        if let Some(why) = why {
            if let Some(slot) = self.shared.slots.lock().await.of(self.id) {
                if let Status::Paired { peer, user_id } = slot.status.clone() {
                    slot.status = Status::Ended { peer, user_id };
                }
            }
            tell_ended(&self.shared.connection, self.owner, "host", why).await;
        }
        session.closed().await;
    }
}

/// One search, from its start until its caller stops it or leaves the bus.
async fn browsing(
    shared: Arc<Shared>,
    id: u64,
    owner: OwnedUniqueName,
    reply: oneshot::Sender<Result<(), Error>>,
) {
    {
        let mut left = pin!(left(&shared.connection, &owner));
        // Whether the search is still on when it returns.
        let mut serve = pin!(async {
            let mut browser = match look(&shared).await {
                Ok(browser) => browser,
                Err(error) => {
                    // Freed before the answer, as for an invitation.
                    shared.slots.lock().await.end_browsing(id);
                    let _ = reply.send(Err(error));
                    return false;
                }
            };
            let _ = reply.send(Ok(()));
            // Read for as long as the search is on: the mDNS crate drops
            // events that are not.
            loop {
                let changed = browser.changed().await.map(<[FoundHost]>::to_vec);
                let stopped = changed.is_none();
                let hosts = changed.unwrap_or_default();
                let list = listed(&hosts);
                match shared.slots.lock().await.browsing_of(id) {
                    Some(browsing) => browsing.hosts = hosts,
                    None => return false,
                }
                if let Some(emitter) = to(&shared.connection, &owner) {
                    // It fails only when the connection is gone.
                    let _ = Assist1::hosts_changed(&emitter, &list).await;
                }
                if stopped {
                    return true;
                }
            }
        });
        tokio::select! {
            biased;
            () = &mut left => {}
            on = &mut serve => if on {
                left.await;
            },
        }
    }
    let run = {
        let mut slots = shared.slots.lock().await;
        match slots.browsing_of(id) {
            Some(browsing) => {
                // This task, which is not to abort itself.
                browsing.task = None;
                slots.stop_search().await
            }
            None => None,
        }
    };
    over(run).await;
}

/// Starts to listen for hosts, if this person can pair with one.
async fn look(shared: &Shared) -> Result<LanBrowser, Error> {
    who_am_i(&shared.connection).await?;
    let subnets = local_network(shared)?;
    (shared.lan.browse)(subnets)
        .await
        .map_err(|error| Error::Failed(error.to_string()))
}

fn local_network(shared: &Shared) -> Result<Vec<Subnet>, Error> {
    let subnets = (shared.lan.addresses)();
    if subnets.is_empty() {
        return Err(no_network());
    }
    Ok(subnets)
}

fn no_network() -> Error {
    Error::NoNetwork("there is no local network to listen on".into())
}

/// A run the person asked for.
struct Run {
    /// The search it was asked in.
    search: u64,
    owner: OwnedUniqueName,
    host: FoundHost,
    code: InvitationCode,
    paired: Arc<AtomicBool>,
    control: Arc<HelperControl>,
    control_cmds: mpsc::UnboundedReceiver<HelperControlCmd>,
}

type Ran = Result<(String, String), Error>;

/// One run against `host`, answered on `reply` with the host's key and its
/// Matrix ID, then its session, until that ends.
async fn one_run(
    shared: Arc<Shared>,
    run: Run,
    mut said: watch::Receiver<Say>,
    reply: oneshot::Sender<Ran>,
) {
    let Run {
        search,
        owner,
        host,
        code,
        paired,
        control,
        control_cmds,
    } = run;
    let (mut session, peer) = match dialled(&shared, host, code, &mut said).await {
        Ok(dialled) => dialled,
        Err(error) => {
            // Over before the answer, so that trying again is not refused.
            drop(said);
            let _ = reply.send(Err(error));
            return;
        }
    };
    paired.store(true, Ordering::SeqCst);
    // With the search gone, so is its pipe.
    let pipe = shared
        .slots
        .lock()
        .await
        .browsing_of(search)
        .and_then(|browsing| browsing.frames.take());
    let frames = session.take_frames();
    // The host has claimed: stopping now only cuts the lookup short. A stop
    // that came after the last message is still there to be seen.
    let mut lookup_said = said.clone();
    // Given up also when the session is over before it answers.
    let (over, cut) = oneshot::channel::<()>();
    let report = async {
        let user_id = tokio::select! {
            biased;
            _ = cut => String::new(),
            _ = ending(&mut lookup_said) => String::new(),
            user_id = verified_user(&shared.connection, &peer) => user_id,
        };
        drop(lookup_said);
        let _ = reply.send(Ok((peer.clone(), user_id)));
    };
    let mut input = None;
    let kept = async {
        let mut helper_control = HelperControlSession {
            connection: &shared.connection,
            owner: &owner,
            state: Arc::clone(&control),
            cmds: control_cmds,
            input: &mut input,
        };
        // Beside `keep`, so that a blocked write holds up nothing else, and
        // dropped with it, which closes the pipe however the session ended.
        let why = tokio::select! {
            why = keep(
                &mut session,
                &mut said,
                None,
                None,
                Some(ControlSide::Helper(&mut helper_control)),
            ) => why,
            never = forward(frames, pipe) => match never {},
        };
        // Before the end is told.
        close_input(&mut input).await;
        drop(over);
        why
    };
    let why = together(kept, report).await;
    control.mark_ended();
    tell_ended(&shared.connection, &owner, "helper", why).await;
    session.closed().await;
}

/// Writes the host's frames to `pipe` as they come, and keeps none. With no
/// pipe, or once its reader has closed it, they are discarded, so that the host
/// is not held up and nothing piles up here. It does not return, so that the
/// pipe stays open for as long as it is polled.
async fn forward(frames: Option<FrameReceiver>, mut pipe: Option<pipe::Sender>) -> Infallible {
    if let Some(mut frames) = frames {
        while let Some(frame) = frames.next().await {
            if let Some(open) = &mut pipe {
                if write_frame(open, &frame).await.is_err() {
                    pipe = None;
                }
            }
        }
    }
    std::future::pending().await
}

async fn write_frame(pipe: &mut pipe::Sender, frame: &[u8]) -> std::io::Result<()> {
    // The session gives out no frame whose length does not fit.
    pipe.write_all(&(frame.len() as u32).to_be_bytes()).await?;
    pipe.write_all(frame).await
}

/// Why the app's input is read no further.
enum Carried {
    /// The app closed its end, or the input stream is over.
    Over,
    /// The app wrote what is not an input message.
    Malformed,
}

/// Passes each message the app writes to `pipe` to the host, on an input
/// stream that `opening` opens for the first one: a stream that is opened and
/// never used could reach the host after control, which ends the session. One
/// message is read at a time, so a stalled stream holds up the app's writes
/// and nothing else. A malformed message closes the pipe and stops control.
async fn carry_input(
    mut pipe: pipe::Receiver,
    opening: impl Future<Output = Option<InputSender>>,
    control: Arc<HelperControl>,
) {
    let mut opening = Some(opening);
    let mut sender = None;
    let carried = loop {
        let message = match app_message(&mut pipe).await {
            Ok(message) => message,
            Err(carried) => break carried,
        };
        if let Some(opening) = opening.take() {
            sender = opening.await;
        }
        let Some(sender) = sender.as_mut() else {
            break Carried::Over;
        };
        if sender.send(message).await.is_err() {
            break Carried::Over;
        }
    };
    drop(pipe);
    if let Carried::Malformed = carried {
        // The session task stops it; nothing here waits for that.
        drop(control.begin_stop());
    }
}

/// One message from the app. An over-long one is refused from its length.
async fn app_message(pipe: &mut pipe::Receiver) -> Result<InputMessage, Carried> {
    let length = usize::from(pipe.read_u16().await.map_err(|_| Carried::Over)?);
    if length > MAX_INPUT_LEN {
        return Err(Carried::Malformed);
    }
    let mut bytes = [0; MAX_INPUT_LEN];
    pipe.read_exact(&mut bytes[..length])
        .await
        .map_err(|_| Carried::Over)?;
    InputMessage::decode(&bytes[..length]).ok_or(Carried::Malformed)
}

/// The run itself. Returns the session and the host's identity key.
async fn dialled(
    shared: &Shared,
    host: FoundHost,
    code: InvitationCode,
    said: &mut watch::Receiver<Say>,
) -> Result<(Session, String), Error> {
    let mut stop = pin!(async {
        ending(said).await;
    });
    let identity = tokio::select! {
        biased;
        () = &mut stop => return Err(stopped_pairing()),
        identity = who_am_i(&shared.connection) => identity?,
    };
    let (subnets, endpoint) = helper_endpoint(&host, &local_network(shared)?)?;
    let signer = BusSigner {
        connection: shared.connection.clone(),
        identity,
    };
    // Why it failed is not passed on: a wrong code and any other refusal look
    // alike.
    let timing = shared.lan.timing;
    let local = Some(subnets);
    let (paired, session) =
        pair_session_until(&host, code, &signer, endpoint, &mut stop, timing, local)
            .await
            .map_err(|error| match error {
                RunError::Stopped => stopped_pairing(),
                _ => not_paired(),
            })?;
    Ok((session, paired.peer().to_hex()))
}

fn not_paired() -> Error {
    Error::Failed("the pairing did not succeed".into())
}

fn stopped_pairing() -> Error {
    Error::Failed("the pairing was stopped".into())
}

/// The subnets and endpoint for a run against `host`. It listens on each local subnet
/// that holds one of the host's addresses, and nowhere else: a subnet that
/// both machines have but do not share, as a container bridge, must not keep
/// it from the one they do.
fn helper_endpoint(
    host: &FoundHost,
    local: &[Subnet],
) -> Result<
    (
        Vec<Subnet>,
        impl Future<Output = Result<Endpoint, RunError>>,
    ),
    Error,
> {
    let holds_one = |subnet: &&Subnet| host.addresses().iter().any(|a| subnet.contains(a.ip()));
    let shared: Vec<Subnet> = local.iter().filter(holds_one).copied().collect();
    if shared.is_empty() {
        return Err(no_network());
    }
    let bound = shared.clone();
    Ok((shared, async move {
        wire::endpoint_on(&bound, Vec::new()).await
    }))
}

/// Makes, binds and announces an invitation. Returns its code, its label and
/// the host that is to wait for a helper.
async fn open(shared: &Shared) -> Result<(Code, String, PairingHost<BusSigner>), Error> {
    let identity = who_am_i(&shared.connection).await?;
    let addresses = local_network(shared)?;
    let failed = |error: &dyn fmt::Display| Error::Failed(error.to_string());
    let now = Instant::now();
    let mut invitation = Invitation::new(identity, now).map_err(|e| failed(&e))?;
    let id = invitation.id();
    let code = invitation
        .code(now)
        .map(|code| Code(code.reveal()))
        .ok_or_else(|| Error::Failed("the invitation is over".into()))?;
    let signer = BusSigner {
        connection: shared.connection.clone(),
        identity,
    };
    let mut host = PairingHost::bind_on(invitation, signer, &addresses)
        .await
        .map_err(|e| failed(&e))?;
    let label = label(id, host.endpoint_key());
    host.announce_with(&shared.lan.announce)
        .map_err(|e| failed(&e))?;
    Ok((code, label, host))
}

/// Calls `org.tunaos.Identity1` on the connection that owns [`BUS_NAME`],
/// which its caller check asks for.
async fn identity<B>(
    connection: &zbus::Connection,
    method: &str,
    body: &B,
) -> zbus::Result<zbus::Message>
where
    B: Serialize + zbus::zvariant::DynamicType,
{
    connection
        .call_method(
            Some(IDENTITY_NAME),
            IDENTITY_PATH,
            Some(IDENTITY_NAME),
            method,
            body,
        )
        .await
}

/// The person's p2panda identity key.
async fn who_am_i(connection: &zbus::Connection) -> Result<VerifyingKey, Error> {
    let reply = identity(connection, "WhoAmI", &())
        .await
        .map_err(|error| match &error {
            zbus::Error::MethodError(name, ..)
                if name.as_str() == "org.tunaos.Identity1.Error.NoAccount" =>
            {
                Error::NoAccount("add a Matrix account in Online Accounts first".into())
            }
            _ => Error::Failed(format!("the identity service: {error}")),
        })?;
    let answer: HashMap<String, zbus::OwnedVariant> = reply.body().deserialize()?;
    answer
        .get("p2panda-key")
        .and_then(|value| <&str>::try_from(&**value).ok())
        .and_then(|key| key.parse().ok())
        .ok_or_else(|| Error::Failed("the identity service gave no key".into()))
}

/// The Matrix ID of `peer`, or nothing when it cannot be verified.
async fn verified_user(connection: &zbus::Connection, peer: &str) -> String {
    let resolve = async {
        let reply = identity(connection, "ResolveIdentityKey", &(peer,))
            .await
            .ok()?;
        let (user_id, verified): (String, bool) = reply.body().deserialize().ok()?;
        verified.then_some(user_id)
    };
    timeout(RESOLVE, resolve)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Signs through `SignAssistPairing`. The handshake verifies what it returns
/// before it is used.
struct BusSigner {
    connection: zbus::Connection,
    identity: VerifyingKey,
}

impl IdentitySigner for BusSigner {
    fn identity(&self) -> VerifyingKey {
        self.identity
    }

    async fn sign(&self, request: &SigningRequest) -> Result<Signature, SignError> {
        let fields = (
            request.role.as_str(),
            &request.invitation[..],
            &request.host_endpoint[..],
            &request.helper_endpoint[..],
            &request.handshake_hash[..],
            request.peer_identity.to_hex(),
        );
        let reply = identity(&self.connection, "SignAssistPairing", &fields)
            .await
            .map_err(|_| SignError)?;
        let signature: Vec<u8> = reply.body().deserialize().map_err(|_| SignError)?;
        Signature::try_from(signature.as_slice()).map_err(|_| SignError)
    }
}

/// Why the service could not serve.
#[derive(Debug)]
pub enum ServeError {
    Bus(zbus::Error),
    /// Another instance owns `org.tunaos.Assist1`.
    AlreadyRunning,
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bus(error) => write!(f, "D-Bus: {error}"),
            Self::AlreadyRunning => write!(f, "{BUS_NAME} is already owned"),
        }
    }
}

impl std::error::Error for ServeError {}

impl From<zbus::Error> for ServeError {
    fn from(error: zbus::Error) -> Self {
        Self::Bus(error)
    }
}

impl From<zbus::fdo::Error> for ServeError {
    fn from(error: zbus::fdo::Error) -> Self {
        Self::Bus(error.into())
    }
}

/// Serves `org.tunaos.Assist1` on `connection` until the bus goes away. It
/// must be called inside a tokio runtime.
pub async fn serve(connection: zbus::Connection) -> Result<(), ServeError> {
    serve_on(connection, Lan::installed()).await
}

async fn serve_on(connection: zbus::Connection, lan: Lan) -> Result<(), ServeError> {
    let shared = Arc::new(Shared {
        connection: connection.clone(),
        runtime: Handle::current(),
        lan,
        slots: Mutex::default(),
    });
    let object = Assist1 {
        shared: Arc::clone(&shared),
    };
    connection.object_server().at(OBJECT_PATH, object).await?;
    // Its stream ends with the connection.
    let bus = zbus::fdo::DBusProxy::new(&connection).await?;
    let mut changes = bus
        .receive_name_owner_changed_with_args(&[(0, BUS_NAME)])
        .await?;
    match connection
        .request_name_with_flags(BUS_NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await
    {
        Ok(RequestNameReply::PrimaryOwner) => {}
        Ok(_) | Err(zbus::Error::NameTaken) => return Err(ServeError::AlreadyRunning),
        Err(error) => return Err(error.into()),
    }
    while changes.next().await.is_some() {}
    let mut slots = shared.slots.lock().await;
    let mut hosted = None;
    if let Some(slot) = &mut slots.slot {
        slot.cancel().await;
        // A claimed one has a session, which is ended and waited for below.
        if slot.live() {
            slot.say.send_replace(Say::End("ended"));
            hosted = Some(slot.say.clone());
        }
    }
    let run = slots.stop_search().await;
    // Its task needs the lock to end.
    drop(slots);
    over(hosted).await;
    if let Some(slot) = &mut shared.slots.lock().await.slot {
        slot.end().await;
    }
    over(run).await;
    Ok(())
}

#[cfg(test)]
mod tests;
