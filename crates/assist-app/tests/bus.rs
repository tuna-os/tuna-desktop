//! The app's client on a private bus, against a stand-in
//! `org.tunaos.Assist1` that records what it is asked.

use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use futures_lite::future;
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app as gst_app;
use tuna_assist_app::client;
use tuna_assist_app::decoder::Picture;
use tuna_assist_app::input::Input;
use tuna_assist_app::model::{self, Code, Control, Press, Screen};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;

const NAME: &str = "org.tunaos.Assist1";
const PATH: &str = "/org/tunaos/Assist1";
const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.tunaos.Assist1.Error")]
enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    NoAccount(String),
}

#[derive(Clone, Default)]
struct Stand {
    /// Each call's method and caller.
    calls: Arc<Mutex<Vec<(&'static str, String)>>>,
    no_account: bool,
    /// Sends an earlier invitation's signals before answering the next.
    stale: bool,
    /// What `ListHosts` gives.
    hosts: Vec<(String, String, bool)>,
    /// The write end of the pipe that `OpenFrames` gave.
    frames: Arc<Mutex<Option<std::fs::File>>>,
    /// What `Pair` was asked for.
    pairs: Arc<Mutex<Vec<(String, String)>>>,
    /// Says the session ended before `Pair` returns.
    end_before_pair: bool,
    /// The read end of each pipe that `OpenInput` gave.
    inputs: Arc<Mutex<Vec<std::fs::File>>>,
}

impl Stand {
    fn record(&self, method: &'static str, header: &Header<'_>) {
        let sender = header.sender().unwrap().to_string();
        self.calls.lock().unwrap().push((method, sender));
    }

    fn methods(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().iter().map(|c| c.0).collect()
    }
}

#[zbus::interface(name = "org.tunaos.Assist1")]
impl Stand {
    async fn start_invitation(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> Result<(String, String), Error> {
        self.record("StartInvitation", &header);
        if self.no_account {
            return Err(Error::NoAccount("none".into()));
        }
        if self.stale {
            let to = header.sender().unwrap().as_str();
            signal(connection, to, "StateChanged", &("paired", KEY, "")).await;
            signal(connection, to, "SessionEnded", &("host", "lost")).await;
        }
        Ok(("ABCDE-FGHJK".into(), "amber-otter".into()))
    }

    fn cancel_invitation(&self, #[zbus(header)] header: Header<'_>) {
        self.record("CancelInvitation", &header);
    }

    fn allow(&self, #[zbus(header)] header: Header<'_>) {
        self.record("Allow", &header);
    }

    fn refuse(&self, #[zbus(header)] header: Header<'_>) {
        self.record("Refuse", &header);
    }

    fn end(&self, #[zbus(header)] header: Header<'_>) {
        self.record("End", &header);
    }

    fn answer_control(&self, allow: bool, #[zbus(header)] header: Header<'_>) {
        let method = if allow {
            "AnswerControl(true)"
        } else {
            "AnswerControl(false)"
        };
        self.record(method, &header);
    }

    fn stop_control(&self, #[zbus(header)] header: Header<'_>) {
        self.record("StopControl", &header);
    }

    fn request_control(&self, #[zbus(header)] header: Header<'_>) {
        self.record("RequestControl", &header);
    }

    fn open_input(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<zbus::OwnedFd> {
        self.record("OpenInput", &header);
        let (read, write) =
            std::io::pipe().map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
        let read = std::fs::File::from(OwnedFd::from(read));
        self.inputs.lock().unwrap().push(read);
        Ok(OwnedFd::from(write).into())
    }

    fn start_browsing(&self, #[zbus(header)] header: Header<'_>) {
        self.record("StartBrowsing", &header);
    }

    fn stop_browsing(&self, #[zbus(header)] header: Header<'_>) {
        self.record("StopBrowsing", &header);
    }

    fn list_hosts(&self, #[zbus(header)] header: Header<'_>) -> Vec<(String, String, bool)> {
        self.record("ListHosts", &header);
        self.hosts.clone()
    }

    fn open_frames(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<zbus::OwnedFd> {
        self.record("OpenFrames", &header);
        let (read, write) =
            std::io::pipe().map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
        *self.frames.lock().unwrap() = Some(std::fs::File::from(OwnedFd::from(write)));
        Ok(OwnedFd::from(read).into())
    }

    async fn pair(
        &self,
        id: String,
        code: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> (String, String) {
        self.record("Pair", &header);
        self.pairs.lock().unwrap().push((id, code));
        if self.end_before_pair {
            let to = header.sender().unwrap().as_str();
            signal(connection, to, "SessionEnded", &("helper", "ended-by-peer")).await;
        }
        (KEY.into(), "@sam:example.org".into())
    }
}

async fn signal<B>(connection: &zbus::Connection, to: &str, name: &str, body: &B)
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    SignalEmitter::new(connection, PATH)
        .unwrap()
        .set_destination(to.try_into().unwrap())
        .emit(NAME, name, body)
        .await
        .unwrap();
}

struct Bus {
    daemon: Child,
    address: String,
}

impl Bus {
    fn start() -> Self {
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon starts");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self {
            daemon,
            address: address.trim().into(),
        }
    }

    async fn connect(&self) -> zbus::Connection {
        zbus::connection::Builder::address(self.address.as_str())
            .build()
            .await
            .unwrap()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

struct App {
    input: Input,
    press: Sender<Press>,
    screens: Receiver<Screen>,
    /// What the window is told to draw: a picture, or `None` to clear it.
    pictures: Receiver<Option<Picture>>,
    stand: Stand,
    service: zbus::Connection,
    /// The app's unique name.
    name: String,
    bus: Bus,
}

async fn within<T>(wait: impl std::future::Future<Output = T>) -> T {
    let late = async {
        async_io::Timer::after(Duration::from_secs(20)).await;
        panic!("nothing happened in time");
    };
    future::or(wait, late).await
}

impl App {
    async fn start(stand: Stand) -> Self {
        let bus = Bus::start();
        let service = zbus::connection::Builder::address(bus.address.as_str())
            .serve_at(PATH, stand.clone())
            .name(NAME)
            .build()
            .await
            .unwrap();
        let connection = bus.connect().await;
        let name = connection.unique_name().unwrap().to_string();
        let (press, presses) = async_channel::unbounded();
        let (show, screens) = async_channel::unbounded();
        let (paint, pictures) = async_channel::unbounded();
        let input = Input::default();
        let steered = input.clone();
        std::thread::spawn(move || {
            let connect = std::future::ready(Ok(connection));
            async_io::block_on(client::run(
                connect,
                presses,
                steered,
                move |screen| {
                    let _ = show.try_send(screen.clone());
                },
                move |picture| {
                    let _ = paint.try_send(picture);
                },
            ))
        });
        let app = Self {
            input,
            press,
            screens,
            pictures,
            stand,
            service,
            name,
            bus,
        };
        assert_eq!(app.screen().await, Screen::Start);
        app
    }

    async fn screen(&self) -> Screen {
        within(self.screens.recv()).await.unwrap()
    }

    async fn press(&self, press: Press) {
        self.press.send(press).await.unwrap();
    }

    async fn invite(&self) {
        self.press(Press::Invite).await;
        assert_eq!(self.screen().await, Screen::Inviting);
        assert!(matches!(self.screen().await, Screen::Waiting { .. }));
    }

    async fn pair(&self) {
        let body = ("paired", KEY, "@sam:example.org");
        signal(&self.service, &self.name, "StateChanged", &body).await;
        assert!(matches!(self.screen().await, Screen::Prompt(_)));
    }

    /// Waits until the stand-in has been asked for `method`. A call that the
    /// app has sent is not yet one that the stand-in has taken in.
    async fn asked_for(&self, method: &'static str) {
        within(async {
            while !self.stand.methods().contains(&method) {
                async_io::Timer::after(Duration::from_millis(5)).await;
            }
        })
        .await;
    }

    async fn over(&self, why: &'static str) {
        while self.screen().await != Screen::Over(why) {}
    }

    /// Takes the bus away, and waits for the window to be given up.
    async fn lose_the_bus(&mut self) {
        self.bus.daemon.kill().unwrap();
        while self.screen().await != Screen::Closed {}
    }
}

#[test]
fn nothing_calls_allow_without_the_press() {
    async_io::block_on(async {
        let app = App::start(Stand::default()).await;
        app.invite().await;
        app.pair().await;
        // Long enough for a call to arrive.
        async_io::Timer::after(Duration::from_millis(300)).await;
        assert_eq!(app.stand.methods(), ["StartInvitation"]);
        app.press(Press::ViewOnly).await;
        assert!(matches!(app.screen().await, Screen::Allowing(_)));
        assert!(matches!(app.screen().await, Screen::Session(_)));
        app.press(Press::End).await;
        app.over(model::ending("ended")).await;
        assert_eq!(app.stand.methods(), ["StartInvitation", "Allow", "End"]);
        // One connection asked for all of it.
        let calls = app.stand.calls.lock().unwrap();
        assert!(calls.iter().all(|(_, sender)| *sender == app.name));
    });
}

#[test]
fn refuse_and_cancel_call_their_methods() {
    async_io::block_on(async {
        let app = App::start(Stand::default()).await;
        app.invite().await;
        app.pair().await;
        app.press(Press::Refuse).await;
        app.over(model::REFUSED).await;
        app.invite().await;
        app.press(Press::Cancel).await;
        assert_eq!(app.screen().await, Screen::Cancelling);
        // The call and the signal travel on different connections: the
        // signal must not be sent before the stand-in has the call.
        app.asked_for("CancelInvitation").await;
        let body = ("cancelled", "", "");
        signal(&app.service, &app.name, "StateChanged", &body).await;
        app.over(model::CANCELLED).await;
        assert_eq!(
            app.stand.methods(),
            [
                "StartInvitation",
                "Refuse",
                "StartInvitation",
                "CancelInvitation"
            ]
        );
    });
}

#[test]
fn an_earlier_invitations_signals_bring_nothing_back() {
    async_io::block_on(async {
        let stand = Stand {
            stale: true,
            ..Stand::default()
        };
        let app = App::start(stand).await;
        // Sent before the reply: the screen goes straight to Waiting.
        app.invite().await;
        app.pair().await;
    });
}

#[test]
fn another_connections_signals_are_ignored() {
    async_io::block_on(async {
        let app = App::start(Stand::default()).await;
        app.invite().await;
        let other = app.bus.connect().await;
        signal(&other, &app.name, "StateChanged", &("paired", KEY, "")).await;
        signal(&other, &app.name, "SessionEnded", &("host", "lost")).await;
        // A round trip through the daemon, so that both have been routed.
        other
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .await
            .unwrap();
        app.pair().await;
    });
}

#[test]
fn an_error_name_and_a_service_that_leaves_are_said() {
    async_io::block_on(async {
        let stand = Stand {
            no_account: true,
            ..Stand::default()
        };
        let app = App::start(stand).await;
        app.press(Press::Invite).await;
        app.over(model::NO_ACCOUNT).await;

        let app = App::start(Stand::default()).await;
        app.invite().await;
        app.service.release_name(NAME).await.unwrap();
        app.over(model::LOST).await;
    });
}

#[test]
fn a_bus_that_goes_away_leaves_no_button_that_does_nothing() {
    async_io::block_on(async {
        // Before anything was asked for, and in an invitation.
        let mut app = App::start(Stand::default()).await;
        app.lose_the_bus().await;
        let mut app = App::start(Stand::default()).await;
        app.invite().await;
        app.lose_the_bus().await;

        // No bus at all.
        let (_press, presses) = async_channel::unbounded();
        let mut shown = Vec::new();
        let connect = std::future::ready(Err(zbus::Error::Unsupported));
        within(client::run(
            connect,
            presses,
            Input::default(),
            |screen| shown.push(screen.clone()),
            |_| {},
        ))
        .await;
        assert_eq!(shown, [Screen::Closed]);
    });
}

impl App {
    async fn control(&self, state: &str) {
        let body = ("host", state);
        signal(&self.service, &self.name, "ControlChanged", &body).await;
    }

    /// Invites, pairs and allows viewing.
    async fn viewed(&self) {
        self.invite().await;
        self.pair().await;
        self.press(Press::ViewOnly).await;
        assert!(matches!(self.screen().await, Screen::Allowing(_)));
        assert!(matches!(self.screen().await, Screen::Session(_)));
    }
}

#[test]
fn control_is_answered_and_stopped_only_on_a_press_over_one_connection() {
    async_io::block_on(async {
        let app = App::start(Stand::default()).await;
        app.viewed().await;
        app.control("requested").await;
        assert!(matches!(app.screen().await, Screen::ControlPrompt(_)));
        // Long enough for a call to arrive.
        async_io::Timer::after(Duration::from_millis(300)).await;
        assert_eq!(app.stand.methods(), ["StartInvitation", "Allow"]);

        app.press(Press::Refuse).await;
        assert!(matches!(app.screen().await, Screen::Session(_)));
        app.asked_for("AnswerControl(false)").await;

        app.control("requested").await;
        assert!(matches!(app.screen().await, Screen::ControlPrompt(_)));
        app.press(Press::AllowControl).await;
        assert!(matches!(app.screen().await, Screen::AllowingControl(_)));
        app.asked_for("AnswerControl(true)").await;
        app.control("granted").await;
        assert!(matches!(app.screen().await, Screen::Controlled(_)));

        app.press(Press::StopControl).await;
        assert!(matches!(app.screen().await, Screen::StoppingControl(_)));
        assert!(matches!(app.screen().await, Screen::Session(_)));
        assert_eq!(
            app.stand.methods(),
            [
                "StartInvitation",
                "Allow",
                "AnswerControl(false)",
                "AnswerControl(true)",
                "StopControl"
            ]
        );
        let calls = app.stand.calls.lock().unwrap();
        assert!(calls.iter().all(|(_, sender)| *sender == app.name));
    });
}

#[test]
fn another_connections_control_signals_bring_no_prompt() {
    async_io::block_on(async {
        let app = App::start(Stand::default()).await;
        app.viewed().await;
        let other = app.bus.connect().await;
        signal(&other, &app.name, "ControlChanged", &("host", "requested")).await;
        other
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .await
            .unwrap();
        let body = ("host", "ended");
        signal(&app.service, &app.name, "SessionEnded", &body).await;
        // The next screen is the end, not a prompt.
        assert_eq!(app.screen().await, Screen::Over(model::ending("ended")));
        // Nor does a late request after it: the next screen is the new one.
        app.control("requested").await;
        app.invite().await;
    });
}

const HOST: (&str, &str, bool) = ("aa", "amber-otter", false);
const CONTESTED: (&str, &str, bool) = ("bb", "calm-heron", true);
const CODE: &str = "ABCDE-FGHJK";

fn host((id, label, contested): (&str, &str, bool)) -> (String, String, bool) {
    (id.into(), label.into(), contested)
}

/// `count` frames that `vp8enc` makes of a test picture, as the pipe has them.
fn encoded(count: u32) -> Vec<u8> {
    gst::init().unwrap();
    let pipeline = gst::parse::launch(&format!(
        "videotestsrc num-buffers={count} pattern=ball ! \
         video/x-raw,format=I420,width=64,height=48,framerate=30/1 ! \
         vp8enc deadline=1 lag-in-frames=0 cpu-used=8 ! appsink name=out sync=false"
    ))
    .unwrap()
    .downcast::<gst::Pipeline>()
    .unwrap();
    let out: gst_app::AppSink = pipeline.by_name("out").unwrap().downcast().unwrap();
    pipeline.set_state(gst::State::Playing).unwrap();
    let mut wire = Vec::new();
    for _ in 0..count {
        let sample = out
            .try_pull_sample(gst::ClockTime::from_seconds(20))
            .expect("an encoded frame");
        let frame = sample.buffer().unwrap().map_readable().unwrap();
        wire.extend_from_slice(&(frame.len() as u32).to_be_bytes());
        wire.extend_from_slice(&frame);
    }
    pipeline.set_state(gst::State::Null).unwrap();
    wire
}

impl App {
    /// Searches, with the hosts of the stand-in, and returns those shown.
    async fn browse(&self) -> Vec<model::Host> {
        self.press(Press::Help).await;
        assert_eq!(self.screen().await, Screen::Searching);
        let Screen::Browsing { hosts, note } = self.screen().await else {
            panic!("no hosts are shown");
        };
        assert_eq!(note, None);
        hosts
    }

    /// Pairs with `HOST` and waits for the viewer.
    async fn view(&self) {
        self.browse().await;
        self.connect("aa").await;
        assert_eq!(self.screen().await, Screen::Pairing);
        assert!(matches!(
            self.screen().await,
            Screen::Viewing(_, Control::Unseen)
        ));
    }

    async fn connect(&self, id: &str) {
        let press = Press::Connect {
            id: id.into(),
            code: Code::new(CODE.into()),
        };
        self.press(press).await;
    }

    async fn picture(&self) -> Option<Picture> {
        within(self.pictures.recv()).await.unwrap()
    }

    /// Waits for the window to be told to clear the picture.
    async fn cleared(&self) {
        while self.picture().await.is_some() {}
    }

    fn write(&self, bytes: &[u8]) {
        let mut frames = self.stand.frames.lock().unwrap();
        frames.as_mut().expect("a pipe").write_all(bytes).unwrap();
    }
}

fn helper_stand() -> Stand {
    Stand {
        hosts: vec![host(HOST), host(CONTESTED)],
        ..Stand::default()
    }
}

#[test]
fn the_helper_lists_hosts_from_one_connection_and_picks_none() {
    async_io::block_on(async {
        let app = App::start(helper_stand()).await;
        let hosts = app.browse().await;
        assert_eq!(hosts.len(), 2);
        assert!(!hosts[0].contested && hosts[1].contested);
        // The pipe comes before the list, and before any pairing.
        assert_eq!(
            app.stand.methods(),
            ["StartBrowsing", "OpenFrames", "ListHosts"]
        );
        async_io::Timer::after(Duration::from_millis(300)).await;
        assert_eq!(app.stand.methods().len(), 3);

        let changed = vec![host(CONTESTED), host(("cc", "quiet-fox", false))];
        signal(&app.service, &app.name, "HostsChanged", &changed).await;
        let Screen::Browsing { hosts, .. } = app.screen().await else {
            panic!("no hosts are shown");
        };
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[1].label, "quiet-fox");

        app.press(Press::Cancel).await;
        app.over(model::STOPPED).await;
        assert_eq!(app.stand.methods().last(), Some(&"StopBrowsing"));
        let calls = app.stand.calls.lock().unwrap();
        assert!(calls.iter().all(|(_, sender)| *sender == app.name));
    });
}

#[test]
fn the_pipes_frames_are_decoded_shown_and_cleared_when_the_session_is_ended() {
    async_io::block_on(async {
        let app = App::start(helper_stand()).await;
        app.view().await;
        assert_eq!(
            *app.stand.pairs.lock().unwrap(),
            [("aa".to_string(), CODE.to_string())]
        );
        app.write(&encoded(3));
        let picture = app.picture().await.expect("a picture");
        assert_eq!((picture.width, picture.height), (64, 48));
        assert_eq!(picture.data.len(), 64 * 48 * 4);

        app.press(Press::End).await;
        app.over(model::ending("ended")).await;
        app.cleared().await;
        assert_eq!(
            app.stand.methods(),
            [
                "StartBrowsing",
                "OpenFrames",
                "ListHosts",
                "Pair",
                "End",
                "StopBrowsing"
            ]
        );
    });
}

#[test]
fn a_session_that_ended_before_pair_returned_is_never_shown() {
    async_io::block_on(async {
        let mut stand = helper_stand();
        stand.end_before_pair = true;
        let app = App::start(stand).await;
        app.browse().await;
        app.connect("aa").await;
        assert_eq!(app.screen().await, Screen::Pairing);
        loop {
            match app.screen().await {
                Screen::Over(why) => {
                    assert_eq!(why, model::ending("ended-by-peer"));
                    break;
                }
                Screen::Viewing(..) => panic!("the ended session was shown"),
                _ => {}
            }
        }
        app.asked_for("StopBrowsing").await;
        assert_eq!(app.stand.methods().last(), Some(&"StopBrowsing"));
        assert!(app.pictures.is_empty());
    });
}

#[test]
fn a_session_that_ends_in_the_service_clears_the_picture() {
    async_io::block_on(async {
        let app = App::start(helper_stand()).await;
        app.view().await;
        app.write(&encoded(2));
        app.picture().await.expect("a picture");
        let body = ("helper", "lost");
        signal(&app.service, &app.name, "SessionEnded", &body).await;
        app.over(model::ending("lost")).await;
        app.cleared().await;

        let app = App::start(helper_stand()).await;
        app.view().await;
        app.write(&encoded(2));
        app.picture().await.expect("a picture");
        app.service.release_name(NAME).await.unwrap();
        app.over(model::LOST).await;
        app.cleared().await;
    });
}

#[test]
fn a_frame_that_is_refused_clears_the_picture_and_says_so() {
    async_io::block_on(async {
        let app = App::start(helper_stand()).await;
        app.view().await;
        app.write(&encoded(2));
        app.picture().await.expect("a picture");
        // A frame of no bytes.
        app.write(&0u32.to_be_bytes());
        app.over(model::VIDEO_FAILED).await;
        app.cleared().await;
        app.asked_for("StopBrowsing").await;
        assert_eq!(app.stand.methods().last(), Some(&"StopBrowsing"));
    });
}

impl App {
    async fn helped(&self, state: &str) {
        let body = ("helper", state);
        signal(&self.service, &self.name, "ControlChanged", &body).await;
    }

    async fn control_is(&self, wanted: Control) {
        loop {
            if let Screen::Viewing(_, control) = self.screen().await {
                if control == wanted {
                    return;
                }
            }
        }
    }

    /// Sees a picture, asks for control and is granted it.
    async fn steer(&self) {
        self.view().await;
        self.write(&encoded(2));
        self.control_is(Control::Off(None)).await;
        self.press(Press::RequestControl).await;
        self.control_is(Control::Requested).await;
        self.asked_for("RequestControl").await;
        self.helped("granted").await;
        self.control_is(Control::On).await;
    }

    /// What arrives on the latest input pipe until the app closes it.
    fn input_until_closed(&self) -> Vec<u8> {
        use std::io::Read;
        let mut read = self.stand.inputs.lock().unwrap().pop().expect("a pipe");
        let (done, bytes) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut all = Vec::new();
            read.read_to_end(&mut all).unwrap();
            done.send(all).unwrap();
        });
        bytes
            .recv_timeout(Duration::from_secs(20))
            .expect("the pipe was not closed")
    }

    fn count(&self, method: &str) -> usize {
        self.stand
            .methods()
            .iter()
            .filter(|m| **m == method)
            .count()
    }
}

/// Key 30 down, and its release when the pipe is closed.
const KEY_PRESSED: [u8; 6] = [0, 4, 1, 0, 30, 1];
const KEY_RELEASED: [u8; 6] = [0, 4, 1, 0, 30, 0];

#[test]
fn input_is_opened_once_for_each_grant_and_written_to_its_pipe() {
    async_io::block_on(async {
        let app = App::start(helper_stand()).await;
        app.view().await;
        app.write(&encoded(2));
        app.control_is(Control::Off(None)).await;
        // View only, and a grant nobody asked for: nothing is opened.
        app.helped("granted").await;
        async_io::Timer::after(Duration::from_millis(300)).await;
        assert!(!app.input.is_open());
        assert_eq!(app.count("RequestControl") + app.count("OpenInput"), 0);

        app.press(Press::RequestControl).await;
        app.control_is(Control::Requested).await;
        app.helped("granted").await;
        app.control_is(Control::On).await;
        app.helped("granted").await;
        app.input.key_down(30, false).unwrap();
        app.press(Press::StopControl).await;
        app.control_is(Control::Stopping).await;
        // Closed at once, before the service says so, with the key released.
        assert_eq!(
            app.input_until_closed(),
            [KEY_PRESSED, KEY_RELEASED].concat()
        );
        app.asked_for("StopControl").await;
        app.helped("ended").await;
        app.control_is(Control::Off(None)).await;
        assert_eq!(app.count("OpenInput"), 1);

        app.press(Press::RequestControl).await;
        app.control_is(Control::Requested).await;
        app.helped("granted").await;
        app.control_is(Control::On).await;
        assert_eq!(app.count("OpenInput"), 2);
        let calls = app.stand.calls.lock().unwrap();
        assert!(calls.iter().all(|(_, sender)| *sender == app.name));
    });
}

#[test]
fn every_ending_closes_the_input_pipe() {
    async_io::block_on(async {
        let sent = [KEY_PRESSED, KEY_RELEASED].concat();
        for ending in ["ended", "refused", "End", "SessionEnded", "service", "bus"] {
            let mut app = App::start(helper_stand()).await;
            app.steer().await;
            app.input.key_down(30, false).unwrap();
            match ending {
                "End" => app.press(Press::End).await,
                "SessionEnded" => {
                    let body = ("helper", "lost");
                    signal(&app.service, &app.name, "SessionEnded", &body).await;
                }
                "service" => {
                    app.service.release_name(NAME).await.unwrap();
                }
                "bus" => app.bus.daemon.kill().unwrap(),
                state => app.helped(state).await,
            }
            assert_eq!(app.input_until_closed(), sent, "{ending}");
            assert!(!app.input.is_open(), "{ending}");
        }
    });
}
