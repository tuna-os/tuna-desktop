//! The screen of an allowed session (ADR 0028, steps 3 and 4b-ii), against
//! stand-ins for the ScreenCast portal and `org.gnome.ScreenSaver` on the
//! private bus. They show what the service asks and closes, not what a real
//! portal does with it: `G-ASSIST-CONSENT` and `G-ASSIST-VIEW` do that. The
//! video is a test picture in the place of `pipewiresrc`.

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::RawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use n0_future::StreamExt;
use tokio::time::timeout;
use zbus::{Message, MessageStream};
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use super::eis_server;
use super::*;
use crate::encoder::EncodeError;
use crate::frames::FrameReceiver;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const CAST: &str = "org.freedesktop.portal.ScreenCast";
const REMOTE: &str = "org.freedesktop.portal.RemoteDesktop";
const DISPLAY_CONFIG: &str = "org.gnome.Mutter.DisplayConfig";
/// The streams of a grant; `None` is the stand-in's one monitor.
type Streams = Option<&'static [(u32, u32)]>;
/// The node the stand-in grants.
const NODE: u32 = 42;

const PICTURE: &str = "videotestsrc is-live=true ! \
                       video/x-raw,width=64,height=64,framerate=30/1 ! identity name=seen";

/// Stands in for `pipewiresrc`.
#[derive(Clone)]
pub(super) struct Video {
    /// What the next source is made of; `None` is a missing element.
    description: Arc<Mutex<Option<String>>>,
    /// The node of each source made.
    made: Arc<Mutex<Vec<u32>>>,
    /// The buffers the sources have produced.
    produced: Arc<AtomicUsize>,
}

impl Default for Video {
    fn default() -> Self {
        Self {
            description: Arc::new(Mutex::new(Some(PICTURE.into()))),
            made: Arc::default(),
            produced: Arc::default(),
        }
    }
}

impl Video {
    pub(super) fn source(&self) -> Arc<Source> {
        let video = self.clone();
        Arc::new(move |remote: RawFd, node| {
            assert!(remote >= 0);
            gst::init().unwrap();
            video.made.lock().unwrap().push(node);
            let description = video.description.lock().unwrap().clone();
            let description =
                description.ok_or_else(|| EncodeError::Unavailable("no pipewiresrc".into()))?;
            let bin = gst::parse::bin_from_description(&description, true).unwrap();
            let pad = bin.static_pad("src").unwrap();
            let produced = Arc::clone(&video.produced);
            pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                produced.fetch_add(1, Ordering::SeqCst);
                gst::PadProbeReturn::Ok
            });
            Ok(bin.upcast())
        })
    }

    fn made(&self) -> Vec<u32> {
        self.made.lock().unwrap().clone()
    }

    /// Returns once no source runs.
    async fn stopped(&self) {
        timeout(PROMPT, async {
            loop {
                let before = self.produced.load(Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(200)).await;
                if self.produced.load(Ordering::SeqCst) == before {
                    return;
                }
            }
        })
        .await
        .expect("the pipeline stops");
    }
}

/// What the stand-in does with a method of the ScreenCast portal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    /// Replies, then sends `Response` with this code.
    Respond(u32),
    /// Replies, and waits for the person for ever.
    Ask,
    /// Never replies.
    Silent,
    /// Replies with a D-Bus error.
    Error,
}

struct RemoteState {
    answers: HashMap<&'static str, Answer>,
    calls: Vec<(String, Vec<(String, String)>)>,
    closed: Vec<&'static str>,
    caller: String,
    session: String,
    devices: Option<u32>,
}

impl Default for RemoteState {
    fn default() -> Self {
        Self {
            answers: HashMap::new(),
            calls: Vec::new(),
            closed: Vec::new(),
            caller: String::new(),
            session: String::new(),
            devices: Some(3),
        }
    }
}

#[derive(Default)]
struct State {
    answers: HashMap<&'static str, Answer>,
    /// The ScreenCast calls: the method and its options, as text.
    calls: Vec<(String, Vec<(String, String)>)>,
    /// What was closed: `request` or `session`.
    closed: Vec<&'static str>,
    caller: String,
    session: String,
    /// Calls not replied to.
    held: Vec<Message>,
    /// The streams `Start` grants, by node and source type, if not one monitor.
    streams: Option<Vec<(u32, u32)>>,
    /// The other end of the remote last given out.
    remote: Option<UnixStream>,
    remote_desktop: RemoteState,
    input: InputState,
}

/// Where the monitor is, what the EIS stand-in offers and what it was sent.
struct InputState {
    /// The position and size the ScreenCast stream says it has.
    stream: Option<((i32, i32), (i32, i32))>,
    /// The logical monitors `org.gnome.Mutter.DisplayConfig` lists, if it
    /// answers.
    layout: Option<Vec<(i32, i32)>>,
    regions: Vec<(u32, u32, u32, u32)>,
    received: eis_server::Received,
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            stream: Some(((0, 0), (1280, 800))),
            layout: Some(vec![(0, 0)]),
            regions: vec![(0, 0, 1280, 800)],
            received: Arc::default(),
        }
    }
}

#[derive(Clone)]
pub(super) struct Portal {
    state: Arc<Mutex<State>>,
    connection: zbus::Connection,
}

fn text(options: &HashMap<String, OwnedVariant>) -> Vec<(String, String)> {
    let mut options: Vec<_> = options
        .iter()
        .map(|(name, value)| (name.clone(), format!("{:?}", **value)))
        .collect();
    options.sort();
    options
}

impl Portal {
    pub(super) async fn start(address: &str) -> Self {
        let connection = connect(address).await;
        let mut messages = MessageStream::from(&connection);
        connection.request_name(PORTAL).await.unwrap();
        connection.request_name(DISPLAY_CONFIG).await.unwrap();
        let portal = Self {
            state: Arc::default(),
            connection,
        };
        let serving = portal.clone();
        tokio::spawn(async move {
            while let Some(Ok(message)) = messages.next().await {
                serving.serve(&message).await;
            }
        });
        portal
    }

    async fn serve(&self, message: &Message) {
        let header = message.header();
        if header.message_type() != zbus::message::Type::MethodCall {
            return;
        }
        let member = header.member().unwrap().to_string();
        let interface = header.interface().unwrap().to_string();
        let sender = header.sender().unwrap().to_string();
        if interface == DISPLAY_CONFIG {
            self.layout(&header).await;
            return;
        }
        if member == "Close" {
            let what = if interface.ends_with("Request") {
                "request"
            } else {
                "session"
            };
            {
                let mut state = self.state.lock().unwrap();
                if state.remote_desktop.caller == sender {
                    state.remote_desktop.closed.push(what);
                } else {
                    state.closed.push(what);
                }
            }
            let _ = self.connection.reply(&header, &()).await;
            return;
        }
        let body = message.body();
        let is_remote = match interface.as_str() {
            CAST => false,
            REMOTE => true,
            other => panic!("the portal was asked on {other} for {member}"),
        };
        let options = match (is_remote, member.as_str()) {
            (_, "CreateSession") => body.deserialize::<HashMap<String, OwnedVariant>>().unwrap(),
            (false, "SelectSources") => {
                let (_, options): (OwnedObjectPath, HashMap<String, OwnedVariant>) =
                    body.deserialize().unwrap();
                options
            }
            (true, "SelectDevices") => {
                let (_, options): (OwnedObjectPath, HashMap<String, OwnedVariant>) =
                    body.deserialize().unwrap();
                options
            }
            (_, "Start") => {
                let (_, parent, options): (OwnedObjectPath, String, HashMap<String, OwnedVariant>) =
                    body.deserialize().unwrap();
                assert_eq!(parent, "");
                options
            }
            (false, "OpenPipeWireRemote") => {
                let (_, options): (OwnedObjectPath, HashMap<String, OwnedVariant>) =
                    body.deserialize().unwrap();
                options
            }
            (true, "ConnectToEIS") => {
                let (_, options): (OwnedObjectPath, HashMap<String, OwnedVariant>) =
                    body.deserialize().unwrap();
                options
            }
            (_, other) => panic!("the portal ({interface}) was asked to {other}"),
        };
        let token = |name: &str| {
            options
                .get(name)
                .and_then(|value| <&str>::try_from(&**value).ok())
                .unwrap_or_default()
                .to_owned()
        };
        let peer = sender.trim_start_matches(':').replace('.', "_");
        let at = |kind: &str, token: &str| {
            format!("/org/freedesktop/portal/desktop/{kind}/{peer}/{token}")
        };
        let request = at("request", &token("handle_token"));
        let answer = {
            let mut state = self.state.lock().unwrap();
            let answer = if is_remote {
                assert_ne!(
                    state.caller, sender,
                    "RemoteDesktop shared ScreenCast's bus connection"
                );
                state.remote_desktop.caller = sender.clone();
                if member == "CreateSession" {
                    state.remote_desktop.session = at("session", &token("session_handle_token"));
                }
                state
                    .remote_desktop
                    .calls
                    .push((member.clone(), text(&options)));
                state
                    .remote_desktop
                    .answers
                    .get(member.as_str())
                    .copied()
                    .unwrap_or(Answer::Respond(0))
            } else {
                assert_ne!(
                    state.remote_desktop.caller, sender,
                    "ScreenCast shared RemoteDesktop's bus connection"
                );
                state.caller = sender.clone();
                if member == "CreateSession" {
                    state.session = at("session", &token("session_handle_token"));
                }
                state.calls.push((member.clone(), text(&options)));
                state
                    .answers
                    .get(member.as_str())
                    .copied()
                    .unwrap_or(Answer::Respond(0))
            };
            if answer == Answer::Silent {
                state.held.push(message.clone());
            }
            answer
        };
        // `OpenPipeWireRemote` is no request: it has no token.
        let request = request.trim_end_matches('/');
        let path = zbus::ObjectPath::try_from(request).unwrap();
        match answer {
            Answer::Silent => {}
            Answer::Error => {
                let name = "org.freedesktop.portal.Error.Failed";
                let _ = self.connection.reply_error(&header, name, &"no").await;
            }
            Answer::Ask => {
                let _ = self.connection.reply(&header, &path).await;
            }
            // Its reply is the descriptor, with no `Response`.
            Answer::Respond(_) if !is_remote && member == "OpenPipeWireRemote" => {
                let (given, kept) = UnixStream::pair().unwrap();
                kept.set_nonblocking(true).unwrap();
                self.state.lock().unwrap().remote = Some(kept);
                let given = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(given));
                let _ = self.connection.reply(&header, &given).await;
            }
            // Its reply is the socket, with no `Response`.
            Answer::Respond(_) if member == "ConnectToEIS" => {
                let (given, served) = UnixStream::pair().unwrap();
                let (regions, received) = {
                    let state = self.state.lock().unwrap();
                    (
                        state.input.regions.clone(),
                        Arc::clone(&state.input.received),
                    )
                };
                eis_server::serve(served, regions, received);
                let given = zbus::OwnedFd::from(std::os::fd::OwnedFd::from(given));
                let _ = self.connection.reply(&header, &given).await;
            }
            Answer::Respond(code) => {
                let _ = self.connection.reply(&header, &path).await;
                let place = self.state.lock().unwrap().input.stream;
                let (session, streams_opt, devices_opt) = {
                    let state = self.state.lock().unwrap();
                    let session = if is_remote {
                        state.remote_desktop.session.clone()
                    } else {
                        state.session.clone()
                    };
                    (session, state.streams.clone(), state.remote_desktop.devices)
                };
                let mut results: HashMap<&str, Variant<'_>> = HashMap::new();
                if member == "CreateSession" {
                    results.insert("session_handle", Variant::from(session.as_str()));
                }
                if !is_remote && member == "Start" {
                    let streams: Vec<(u32, HashMap<&str, Variant<'_>>)> = streams_opt
                        .unwrap_or_else(|| vec![(NODE, 1)])
                        .into_iter()
                        .map(|(node, kind)| {
                            let mut stream = HashMap::from([("source_type", Variant::from(kind))]);
                            if let Some((position, size)) = place {
                                stream.insert("position", Variant::from(position));
                                stream.insert("size", Variant::from(size));
                            }
                            (node, stream)
                        })
                        .collect();
                    results.insert("streams", Variant::from(streams));
                }
                if is_remote && member == "Start" {
                    if let Some(devices) = devices_opt {
                        results.insert("devices", Variant::from(devices));
                    }
                }
                self.connection
                    .emit_signal(
                        Some(sender.as_str()),
                        request,
                        "org.freedesktop.portal.Request",
                        "Response",
                        &(code, results),
                    )
                    .await
                    .unwrap();
            }
        }
    }

    async fn layout(&self, header: &zbus::message::Header<'_>) {
        type Spec = (String, String, String, String);
        type Properties = HashMap<String, OwnedVariant>;
        type Mode = (String, i32, i32, f64, f64, Vec<f64>, Properties);
        type Monitors = Vec<(Spec, Vec<Mode>, Properties)>;
        type Logical = Vec<(i32, i32, f64, u32, bool, Vec<Spec>, Properties)>;
        let layout = self.state.lock().unwrap().input.layout.clone();
        let Some(layout) = layout else {
            let name = "org.freedesktop.DBus.Error.Failed";
            let _ = self.connection.reply_error(header, name, &"no").await;
            return;
        };
        let logical: Logical = layout
            .into_iter()
            .map(|(x, y)| (x, y, 1.0, 0, false, Vec::new(), HashMap::new()))
            .collect();
        let state = (1u32, Monitors::new(), logical, Properties::new());
        let _ = self.connection.reply(header, &state).await;
    }

    /// Where the stream and the layout's monitors are, and the EIS regions.
    pub(super) fn places(
        &self,
        stream: Option<((i32, i32), (i32, i32))>,
        layout: Option<&[(i32, i32)]>,
        regions: &[(u32, u32, u32, u32)],
    ) {
        let input = &mut self.state.lock().unwrap().input;
        input.stream = stream;
        input.layout = layout.map(<[_]>::to_vec);
        input.regions = regions.to_vec();
    }

    /// What the EIS stand-in was sent, once it includes `last`.
    pub(super) async fn received(&self, last: &str) -> Vec<String> {
        let received = Arc::clone(&self.state.lock().unwrap().input.received);
        let log = Arc::clone(&received);
        until_true(move || log.lock().unwrap().iter().any(|line| line == last)).await;
        let lines = received.lock().unwrap().clone();
        lines
    }

    pub(super) fn answer(&self, method: &'static str, answer: Answer) {
        self.state.lock().unwrap().answers.insert(method, answer);
    }

    pub(super) fn methods(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        state
            .calls
            .iter()
            .map(|(method, _)| method.clone())
            .collect()
    }

    fn grants(&self, streams: &[(u32, u32)]) {
        self.state.lock().unwrap().streams = Some(streams.to_vec());
    }

    /// Returns once every copy of the remote given out is closed.
    async fn remote_closed(&self) {
        let mut remote = self.state.lock().unwrap().remote.take().unwrap();
        until_true(move || matches!(remote.read(&mut [0; 1]), Ok(0))).await;
    }

    pub(super) fn closed(&self) -> Vec<&'static str> {
        self.state.lock().unwrap().closed.clone()
    }

    /// Until the `method` call has arrived.
    pub(super) async fn asked(&self, method: &str) {
        until_true(|| self.methods().iter().any(|m| m == method)).await;
    }

    /// The person's Stop, or a lost backend: the portal closes the session.
    pub(super) async fn close_session(&self) {
        let (caller, session) = {
            let state = self.state.lock().unwrap();
            (state.caller.clone(), state.session.clone())
        };
        let details: HashMap<&str, Variant<'_>> = HashMap::new();
        self.connection
            .emit_signal(
                Some(caller.as_str()),
                session.as_str(),
                "org.freedesktop.portal.Session",
                "Closed",
                &details,
            )
            .await
            .unwrap();
    }

    /// Whether the connection that asked is still on the bus.
    async fn asker_stays(&self) -> bool {
        let caller = self.state.lock().unwrap().caller.clone();
        let bus = zbus::fdo::DBusProxy::new(&self.connection).await.unwrap();
        bus.name_has_owner(caller.as_str().try_into().unwrap())
            .await
            .unwrap()
    }

    /// Replies, late, to what was not replied to.
    async fn reply_now(&self) {
        let held = std::mem::take(&mut self.state.lock().unwrap().held);
        for message in held {
            let path = zbus::ObjectPath::try_from("/late").unwrap();
            let _ = self.connection.reply(&message.header(), &path).await;
        }
    }

    pub(super) fn remote_answer(&self, method: &'static str, answer: Answer) {
        self.state
            .lock()
            .unwrap()
            .remote_desktop
            .answers
            .insert(method, answer);
    }

    pub(super) fn remote_devices(&self, devices: Option<u32>) {
        self.state.lock().unwrap().remote_desktop.devices = devices;
    }

    pub(super) fn remote_methods(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .remote_desktop
            .calls
            .iter()
            .map(|(method, _)| method.clone())
            .collect()
    }

    pub(super) fn remote_calls(&self) -> Vec<(String, Vec<(String, String)>)> {
        self.state.lock().unwrap().remote_desktop.calls.clone()
    }

    pub(super) fn remote_desktop_closed(&self) -> Vec<&'static str> {
        self.state.lock().unwrap().remote_desktop.closed.clone()
    }

    pub(super) fn remote_caller(&self) -> String {
        self.state.lock().unwrap().remote_desktop.caller.clone()
    }

    pub(super) fn cast_caller(&self) -> String {
        self.state.lock().unwrap().caller.clone()
    }

    pub(super) async fn remote_asked(&self, method: &str) {
        until_true(|| self.remote_methods().iter().any(|m| m == method)).await;
    }

    pub(super) async fn close_remote_session(&self) {
        let (caller, session) = {
            let state = self.state.lock().unwrap();
            (
                state.remote_desktop.caller.clone(),
                state.remote_desktop.session.clone(),
            )
        };
        let details: HashMap<&str, Variant<'_>> = HashMap::new();
        self.connection
            .emit_signal(
                Some(caller.as_str()),
                session.as_str(),
                "org.freedesktop.portal.Session",
                "Closed",
                &details,
            )
            .await
            .unwrap();
    }

    pub(super) async fn remote_asker_stays(&self) -> bool {
        let caller = self.state.lock().unwrap().remote_desktop.caller.clone();
        if caller.is_empty() {
            return false;
        }
        let bus = zbus::fdo::DBusProxy::new(&self.connection).await.unwrap();
        bus.name_has_owner(caller.as_str().try_into().unwrap())
            .await
            .unwrap()
    }
}

/// `org.gnome.ScreenSaver`, as the shell serves it.
pub(super) struct Desk {
    locked: Arc<Mutex<bool>>,
    /// Whether `GetActive` fails.
    broken: Arc<Mutex<bool>>,
    connection: zbus::Connection,
}

const SAVER: &str = "org.gnome.ScreenSaver";

impl Desk {
    pub(super) async fn start(address: &str) -> Self {
        let connection = connect(address).await;
        let mut messages = MessageStream::from(&connection);
        connection.request_name(SAVER).await.unwrap();
        let locked: Arc<Mutex<bool>> = Arc::default();
        let broken: Arc<Mutex<bool>> = Arc::default();
        let (state, fails) = (Arc::clone(&locked), Arc::clone(&broken));
        let replies = connection.clone();
        tokio::spawn(async move {
            while let Some(Ok(message)) = messages.next().await {
                let header = message.header();
                if header.message_type() == zbus::message::Type::MethodCall {
                    let active = *state.lock().unwrap();
                    if *fails.lock().unwrap() {
                        let name = "org.freedesktop.DBus.Error.Failed";
                        let _ = replies.reply_error(&header, name, &"busy").await;
                    } else {
                        let _ = replies.reply(&header, &active).await;
                    }
                }
            }
        });
        Self {
            locked,
            broken,
            connection,
        }
    }

    pub(super) async fn lock(&self) {
        *self.locked.lock().unwrap() = true;
        self.connection
            .emit_signal(
                None::<()>,
                "/org/gnome/ScreenSaver",
                SAVER,
                "ActiveChanged",
                &true,
            )
            .await
            .unwrap();
    }

    /// Its state cannot be read any more.
    async fn gone(&self) {
        self.connection.release_name(SAVER).await.unwrap();
    }

    /// It is served again, as after a restart of the shell.
    async fn back(&self) {
        self.connection.request_name(SAVER).await.unwrap();
    }

    /// Whether it answers, without leaving the bus.
    fn answers(&self, answers: bool) {
        *self.broken.lock().unwrap() = !answers;
    }
}

async fn until_true(mut done: impl FnMut() -> bool) {
    timeout(WAIT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("it happens");
}

/// Until the asking connection has left the bus.
pub(super) async fn gone(portal: &Portal) {
    timeout(PROMPT, async {
        while portal.asker_stays().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the portal's client leaves");
}

pub(super) async fn remote_gone(portal: &Portal) {
    timeout(PROMPT, async {
        while portal.remote_asker_stays().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the remote desktop portal's client leaves");
}

/// A claimed invitation whose pairing has been reported.
pub(super) async fn hosting(desktop: &Desktop) -> (Client, Session) {
    let mut caller = desktop.client().await;
    let (_, session) = claimed(desktop, &caller).await;
    assert_eq!(caller.signal().await.0, "paired");
    (caller, session)
}

const ALL: [&str; 4] = [
    "CreateSession",
    "SelectSources",
    "Start",
    "OpenPipeWireRemote",
];

/// Allowed, and the portal has been asked for all of it.
pub(super) async fn granted(desktop: &Desktop) -> (Client, Session) {
    let (caller, session) = hosting(desktop).await;
    caller.allow().await.unwrap();
    desktop.portal.asked("Start").await;
    (caller, session)
}

/// The helper is told it is viewing.
pub(super) async fn viewed(session: &mut Session) {
    let event = timeout(WAIT, session.event()).await.expect("an event");
    assert_eq!(event, SessionEvent::Viewing);
}

/// Allowed, and the grant has been taken: no request is left to close.
pub(super) async fn answered(desktop: &Desktop) -> (Client, Session) {
    let (caller, mut session) = granted(desktop).await;
    viewed(&mut session).await;
    (caller, session)
}

/// Allowed, granted, and a frame has arrived.
pub(super) async fn viewing(desktop: &Desktop) -> (Client, Session, FrameReceiver) {
    let (caller, mut session) = granted(desktop).await;
    viewed(&mut session).await;
    let mut frames = session.take_frames().unwrap();
    let frame = timeout(WAIT, frames.next()).await.expect("a frame");
    assert!(frame.is_some_and(|frame| !frame.is_empty()));
    (caller, session, frames)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_portal_is_not_asked_without_an_allow() {
    let desktop = Desktop::start().await;
    let (caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, Duration::from_millis(500)).await;
    assert_eq!(desktop.portal.methods(), [""; 0]);
    caller.refuse().await.unwrap();
    assert_eq!(desktop.portal.methods(), [""; 0]);

    let desktop = Desktop::answering(Duration::from_secs(1)).await;
    let (mut caller, _session) = hosting(&desktop).await;
    assert_eq!(caller.session_ended().await, why("host", "no-answer"));
    assert!(caller.allow().await.is_err());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(desktop.portal.methods(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn allow_asks_for_one_monitor_with_the_cursor_and_nothing_kept() {
    let desktop = Desktop::start().await;
    let (_caller, mut session) = granted(&desktop).await;
    viewed(&mut session).await;
    // The session goes on.
    lasts(&mut session, Duration::from_millis(500)).await;
    let calls = desktop.portal.state.lock().unwrap().calls.clone();
    let names = |options: &[(String, String)]| -> Vec<String> {
        options.iter().map(|(name, _)| name.clone()).collect()
    };
    assert_eq!(desktop.portal.methods(), ALL);
    assert_eq!(names(&calls[0].1), ["handle_token", "session_handle_token"]);
    let select: Vec<_> = calls[1]
        .1
        .iter()
        .filter(|(name, _)| name != "handle_token")
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(
        select,
        [
            ("cursor_mode", "U32(2)"),
            ("multiple", "Bool(false)"),
            ("persist_mode", "U32(0)"),
            ("types", "U32(1)"),
        ]
    );
    assert_eq!(names(&calls[2].1), ["handle_token"]);
    assert_eq!(desktop.portal.closed(), [""; 0]);
}

/// The portal's session is closed, and its client leaves the bus.
async fn withdrawn(desktop: &Desktop) {
    gone(&desktop.portal).await;
    assert_eq!(desktop.portal.closed(), ["session"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_ending_closes_the_portal_session() {
    // This side's End, which returns once it is closed.
    let desktop = Desktop::start().await;
    let (caller, _session) = answered(&desktop).await;
    caller.end().await.unwrap();
    assert_eq!(desktop.portal.closed(), ["session"]);
    withdrawn(&desktop).await;

    // The peer's.
    let desktop = Desktop::start().await;
    let (_caller, session) = answered(&desktop).await;
    session.end();
    withdrawn(&desktop).await;

    // The caller leaving the bus.
    let desktop = Desktop::start().await;
    let (caller, _session) = answered(&desktop).await;
    caller.connection.close().await.unwrap();
    withdrawn(&desktop).await;

    // The service stopping.
    let desktop = Desktop::start().await;
    let (_caller, _session) = answered(&desktop).await;
    desktop.served.clone().close().await.unwrap();
    withdrawn(&desktop).await;

    // The session's lifetime; silence and the rest end it the same way.
    let timing = Timing {
        lifetime: Duration::from_secs(2),
        ..Timing::default()
    };
    let desktop = Desktop::timed(vec![loopback()], ANSWER, timing).await;
    let (_caller, _session) = answered(&desktop).await;
    withdrawn(&desktop).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ending_while_a_call_is_pending_closes_it() {
    for (at, answer) in [
        ("CreateSession", Answer::Ask),
        ("SelectSources", Answer::Ask),
        ("Start", Answer::Ask),
        ("Start", Answer::Silent),
    ] {
        let desktop = Desktop::start().await;
        desktop.portal.answer(at, answer);
        let (caller, _session) = hosting(&desktop).await;
        caller.allow().await.unwrap();
        desktop.portal.asked(at).await;
        // So that a reply that is coming has come.
        tokio::time::sleep(Duration::from_millis(200)).await;
        caller.end().await.unwrap();
        gone(&desktop.portal).await;
        assert_eq!(
            desktop.portal.closed(),
            ["request", "session"],
            "{at} {answer:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_reply_leaves_no_grant() {
    let desktop = Desktop::start().await;
    desktop.portal.answer("CreateSession", Answer::Silent);
    let (caller, _session) = hosting(&desktop).await;
    caller.allow().await.unwrap();
    desktop.portal.asked("CreateSession").await;
    caller.end().await.unwrap();
    // The asker is gone, so the portal drops whatever it makes for it.
    gone(&desktop.portal).await;
    desktop.portal.reply_now().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(desktop.portal.methods(), ["CreateSession"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_failed_or_closed_portal_ends_the_session() {
    for (at, answer) in [
        ("CreateSession", Answer::Error),
        ("SelectSources", Answer::Respond(2)),
        ("Start", Answer::Respond(1)),
    ] {
        let desktop = Desktop::start().await;
        desktop.portal.answer(at, answer);
        let (mut caller, mut session) = hosting(&desktop).await;
        caller.allow().await.unwrap();
        assert_eq!(caller.session_ended().await, why("host", "portal"), "{at}");
        assert_eq!(ended(&mut session).await, BY_PEER);
        gone(&desktop.portal).await;
    }
    let desktop = Desktop::start().await;
    let (mut caller, mut session) = granted(&desktop).await;
    viewed(&mut session).await;
    lasts(&mut session, Duration::from_millis(300)).await;
    desktop.portal.close_session().await;
    assert_eq!(caller.session_ended().await, why("host", "portal"));
    assert_eq!(ended(&mut session).await, BY_PEER);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lock_ends_the_session_before_and_after_the_grant() {
    // Before the answer.
    let desktop = Desktop::start().await;
    let (mut caller, mut session) = hosting(&desktop).await;
    desktop.saver.lock().await;
    assert_eq!(caller.session_ended().await, why("host", "locked"));
    assert_eq!(ended(&mut session).await, BY_PEER);
    assert_eq!(desktop.portal.methods(), [""; 0]);

    // While the portal asks, and after it has granted.
    for answer in [Answer::Ask, Answer::Respond(0)] {
        let desktop = Desktop::start().await;
        desktop.portal.answer("Start", answer);
        let (mut caller, mut session) = granted(&desktop).await;
        if answer == Answer::Respond(0) {
            viewed(&mut session).await;
        }
        lasts(&mut session, Duration::from_millis(300)).await;
        desktop.saver.lock().await;
        assert_eq!(caller.session_ended().await, why("host", "locked"));
        gone(&desktop.portal).await;
        assert!(desktop.portal.closed().contains(&"session"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_lock_state_gets_no_screen() {
    let desktop = Desktop::start().await;
    desktop.saver.gone().await;
    let (mut caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, Duration::from_millis(300)).await;
    caller.allow().await.unwrap();
    assert_eq!(caller.session_ended().await, why("host", "no-lock-state"));
    assert_eq!(desktop.portal.methods(), [""; 0]);

    // Lost after the grant.
    let desktop = Desktop::start().await;
    let (mut caller, mut session) = granted(&desktop).await;
    viewed(&mut session).await;
    lasts(&mut session, Duration::from_millis(300)).await;
    desktop.saver.gone().await;
    assert_eq!(caller.session_ended().await, why("host", "no-lock-state"));
    gone(&desktop.portal).await;
}

/// Locks before the answer, which ends the session with nothing asked.
async fn locks_before_allow(desktop: &Desktop, caller: &mut Client, session: &mut Session) {
    desktop.saver.lock().await;
    assert_eq!(caller.session_ended().await, why("host", "locked"));
    assert_eq!(ended(session).await, BY_PEER);
    assert!(caller.allow().await.is_err());
    assert_eq!(desktop.portal.methods(), [""; 0]);
}

/// Long enough for the lock state to be tried, and not to end the session.
const UNREAD: Duration = Duration::from_millis(500);

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_saver_that_comes_back_is_watched_again() {
    let desktop = Desktop::start().await;
    let (mut caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, UNREAD).await;
    desktop.saver.gone().await;
    lasts(&mut session, UNREAD).await;
    desktop.saver.back().await;
    lasts(&mut session, UNREAD).await;
    locks_before_allow(&desktop, &mut caller, &mut session).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_saver_that_appears_after_the_claim_is_watched() {
    let desktop = Desktop::start().await;
    desktop.saver.gone().await;
    let (mut caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, UNREAD).await;
    desktop.saver.back().await;
    locks_before_allow(&desktop, &mut caller, &mut session).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lock_state_that_could_not_be_read_is_read_again() {
    // The same owner all along, so only trying again finds it.
    let desktop = Desktop::start().await;
    desktop.saver.answers(false);
    let (mut caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, UNREAD).await;
    desktop.saver.answers(true);
    locks_before_allow(&desktop, &mut caller, &mut session).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bus_connection_that_failed_is_made_again() {
    let desktop = Desktop::start().await;
    desktop.bus_fails.store(true, Ordering::SeqCst);
    let (mut caller, mut session) = hosting(&desktop).await;
    lasts(&mut session, UNREAD).await;
    assert!(!desktop.bus_fails.load(Ordering::SeqCst), "it was tried");
    locks_before_allow(&desktop, &mut caller, &mut session).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_viewing_and_no_frame_before_the_grant() {
    let desktop = Desktop::start().await;
    desktop.portal.answer("Start", Answer::Ask);
    let (_caller, mut session) = granted(&desktop).await;
    let mut frames = session.take_frames().unwrap();
    lasts(&mut session, Duration::from_millis(500)).await;
    let frame = timeout(Duration::from_millis(500), frames.next()).await;
    assert!(frame.is_err(), "a frame before the grant");
    assert_eq!(desktop.video.made(), [0u32; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn after_the_grant_the_granted_node_is_sent_to_the_helper() {
    let desktop = Desktop::start().await;
    let (_caller, _session, mut frames) = viewing(&desktop).await;
    assert_eq!(desktop.video.made(), [NODE]);
    for _ in 0..3 {
        assert!(timeout(WAIT, frames.next()).await.unwrap().is_some());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_stream_list_or_remote_ends_the_session() {
    let cases: [(Streams, Answer); 5] = [
        (Some(&[]), Answer::Respond(0)),
        (Some(&[(1, 1), (2, 1)]), Answer::Respond(0)),
        // A window, not a monitor.
        (Some(&[(1, 2)]), Answer::Respond(0)),
        (None, Answer::Error),
        // A reply with no descriptor.
        (None, Answer::Ask),
    ];
    for (streams, remote) in cases {
        let desktop = Desktop::start().await;
        if let Some(streams) = streams {
            desktop.portal.grants(streams);
        }
        desktop.portal.answer("OpenPipeWireRemote", remote);
        let (mut caller, mut session) = hosting(&desktop).await;
        caller.allow().await.unwrap();
        assert_eq!(
            caller.session_ended().await,
            why("host", "portal"),
            "{streams:?} {remote:?}"
        );
        assert_eq!(ended(&mut session).await, BY_PEER);
        assert_eq!(desktop.video.made(), [0u32; 0]);
        gone(&desktop.portal).await;
    }
}

/// The pipeline is stopped, the remote and the portal session are closed, and
/// the helper gets no frame.
async fn nothing_follows(desktop: &Desktop, mut frames: FrameReceiver) {
    timeout(PROMPT, async { while frames.next().await.is_some() {} })
        .await
        .expect("no more frames");
    desktop.video.stopped().await;
    desktop.portal.remote_closed().await;
    gone(&desktop.portal).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_frame_follows_an_ending_and_the_remote_is_closed() {
    // This side's End.
    let desktop = Desktop::start().await;
    let (caller, _session, frames) = viewing(&desktop).await;
    caller.end().await.unwrap();
    nothing_follows(&desktop, frames).await;

    // The peer's.
    let desktop = Desktop::start().await;
    let (_caller, session, frames) = viewing(&desktop).await;
    session.end();
    nothing_follows(&desktop, frames).await;

    // The helper disconnecting.
    let desktop = Desktop::start().await;
    let (_caller, session, frames) = viewing(&desktop).await;
    drop(session);
    nothing_follows(&desktop, frames).await;

    // A lock.
    let desktop = Desktop::start().await;
    let (mut caller, _session, frames) = viewing(&desktop).await;
    desktop.saver.lock().await;
    assert_eq!(caller.session_ended().await, why("host", "locked"));
    nothing_follows(&desktop, frames).await;

    // The portal closing its session.
    let desktop = Desktop::start().await;
    let (mut caller, _session, frames) = viewing(&desktop).await;
    desktop.portal.close_session().await;
    assert_eq!(caller.session_ended().await, why("host", "portal"));
    nothing_follows(&desktop, frames).await;

    // The caller leaving the bus.
    let desktop = Desktop::start().await;
    let (caller, _session, frames) = viewing(&desktop).await;
    caller.connection.close().await.unwrap();
    nothing_follows(&desktop, frames).await;

    // The service stopping.
    let desktop = Desktop::start().await;
    let (_caller, _session, frames) = viewing(&desktop).await;
    desktop.served.clone().close().await.unwrap();
    nothing_follows(&desktop, frames).await;

    // The session's lifetime.
    let timing = Timing {
        lifetime: Duration::from_secs(3),
        ..Timing::default()
    };
    let desktop = Desktop::timed(vec![loopback()], ANSWER, timing).await;
    let (_caller, _session, frames) = viewing(&desktop).await;
    nothing_follows(&desktop, frames).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_source_or_a_failing_pipeline_ends_the_session_with_a_reason() {
    let breaks = "videotestsrc is-live=true ! video/x-raw,width=64,height=64 ! \
                  identity error-after=10";
    for (description, reason) in [(None, "no-video"), (Some(breaks), "video")] {
        let desktop = Desktop::start().await;
        *desktop.video.description.lock().unwrap() = description.map(str::to_owned);
        let (mut caller, mut session) = hosting(&desktop).await;
        caller.allow().await.unwrap();
        assert_eq!(caller.session_ended().await, why("host", reason));
        assert_eq!(ended(&mut session).await, BY_PEER);
        desktop.portal.remote_closed().await;
        gone(&desktop.portal).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_the_portal_takes_away_ends_the_session_for_the_portals_reason() {
    let desktop = Desktop::start().await;
    // It breaks before the portal says that it closed the session, as when
    // the node is removed.
    *desktop.video.description.lock().unwrap() = Some(
        "videotestsrc is-live=true ! video/x-raw,width=64,height=64 ! identity error-after=10"
            .into(),
    );
    let (mut caller, _session) = hosting(&desktop).await;
    caller.allow().await.unwrap();
    // The last buffer before the error.
    until_true(|| desktop.video.produced.load(Ordering::SeqCst) >= 9).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    desktop.portal.close_session().await;
    assert_eq!(caller.session_ended().await, why("host", "portal"));
}
