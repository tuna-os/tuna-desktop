//! The app's client on a private bus, against a stand-in
//! `org.tunaos.Assist1` that records what it is asked.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use futures_lite::future;
use tuna_assist_app::client;
use tuna_assist_app::model::{self, Press, Screen};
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
    press: Sender<Press>,
    screens: Receiver<Screen>,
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
        std::thread::spawn(move || {
            let connect = std::future::ready(Ok(connection));
            async_io::block_on(client::run(connect, presses, move |screen| {
                let _ = show.try_send(screen.clone());
            }))
        });
        let app = Self {
            press,
            screens,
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
        within(client::run(connect, presses, |screen| {
            shown.push(screen.clone())
        }))
        .await;
        assert_eq!(shown, [Screen::Closed]);
    });
}
