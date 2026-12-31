//! `impl.portal.Access` of the GTK shell, the fallback (ADR 0034): what it passes on to the GTK
//! backend, on a private bus, and through the real `xdg-desktop-portal` with the shipped
//! `tuna.portal` and `tuna-portals.conf`. The GTK backend is a stand-in that answers as told.
//! Skips without `dbus-daemon` or the portal, unless `TUNA_REQUIRE_PORTAL` is set.

use std::collections::HashMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_lite::StreamExt;
use tuna_shell_host::lockdown::{LockdownBus, ACCESS_IFACE, LOCKDOWN_NAME, LOCKDOWN_PATH};
use zbus::{Connection, OwnedObjectPath, OwnedVariant};

const GTK: &str = "org.freedesktop.impl.portal.desktop.gtk";
const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const ACCOUNTS: &str = "org.tunaos.portal.Accounts";
const STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";

/// The answer the stand-in gives next; [`WAIT`] keeps the call open until a `Close`.
const WAIT: u32 = 99;

#[derive(Clone)]
struct Gtk {
    answer: Arc<Mutex<u32>>,
    events: Arc<Mutex<Sender<String>>>,
    closed: (async_channel::Sender<()>, async_channel::Receiver<()>),
}

struct GtkRequest(Gtk);

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl GtkRequest {
    async fn close(&self) {
        let _ = self.0.events.lock().unwrap().send("close".into());
        let _ = self.0.closed.0.send(()).await;
    }
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Access")]
impl Gtk {
    #[allow(clippy::too_many_arguments)]
    async fn access_dialog(
        &self,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        _subtitle: String,
        _body: String,
        _options: HashMap<String, OwnedVariant>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        let answer = *self.answer.lock().unwrap();
        server.at(&handle, GtkRequest(self.clone())).await.unwrap();
        let _ = self.events.lock().unwrap().send(format!("asked {title}"));
        let answer = if answer == WAIT {
            let _ = self.closed.1.recv().await;
            2
        } else {
            answer
        };
        server.remove::<GtkRequest, _>(&handle).await.unwrap();
        (answer, HashMap::new())
    }
}

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn skip(what: &str) {
    assert!(std::env::var_os("TUNA_REQUIRE_PORTAL").is_none(), "{what}");
    eprintln!("SKIP access portal test: {what}");
}

fn private_bus(home: &Path) -> Option<(String, Kill)> {
    let mut daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .env("HOME", home)
        .env("XDG_DATA_HOME", home)
        .env("XDG_RUNTIME_DIR", home)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut address = String::new();
    std::io::BufReader::new(daemon.stdout.take()?)
        .read_line(&mut address)
        .ok()?;
    Some((address.trim().to_owned(), Kill(daemon)))
}

fn connect(address: &str) -> Connection {
    zbus::block_on(zbus::connection::Builder::address(address).build()).unwrap()
}

struct Fixture {
    address: String,
    lockdown: LockdownBus,
    gtk: Connection,
    answer: Arc<Mutex<u32>>,
    events: Receiver<String>,
    home: tempfile::TempDir,
    _daemon: Kill,
}

impl Fixture {
    fn new() -> Option<Self> {
        let home = tempfile::tempdir().unwrap();
        let Some((address, daemon)) = private_bus(home.path()) else {
            skip("no dbus-daemon");
            return None;
        };
        let mut lockdown = LockdownBus::new();
        assert!(lockdown.ensure_at(&address));
        let (sender, events) = channel();
        let answer = Arc::new(Mutex::new(0));
        let gtk = connect(&address);
        let stand_in = Gtk {
            answer: answer.clone(),
            events: Arc::new(Mutex::new(sender)),
            closed: async_channel::unbounded(),
        };
        zbus::block_on(gtk.object_server().at(LOCKDOWN_PATH, stand_in)).unwrap();
        zbus::block_on(gtk.request_name(GTK)).unwrap();
        Some(Self {
            address,
            lockdown,
            gtk,
            answer,
            events,
            home,
            _daemon: daemon,
        })
    }

    fn answer(&self, answer: u32) {
        *self.answer.lock().unwrap() = answer;
    }

    fn event(&self) -> String {
        self.events
            .recv_timeout(Duration::from_secs(10))
            .expect("the GTK backend hears of it")
    }

    fn caller(&self, name: Option<&str>) -> Connection {
        let conn = connect(&self.address);
        if let Some(name) = name {
            zbus::block_on(conn.request_name(name)).unwrap();
        }
        conn
    }
}

fn dialog(handle: &str) -> zbus::Message {
    let options = HashMap::<String, OwnedVariant>::new();
    let handle = OwnedObjectPath::try_from(handle).unwrap();
    let body = (handle, "a.b", "", "Title", "", "Body", options);
    zbus::Message::method_call(LOCKDOWN_PATH, "AccessDialog")
        .destination(LOCKDOWN_NAME)
        .interface(ACCESS_IFACE)
        .build(&body)
        .unwrap()
}

fn close_message(handle: &str) -> zbus::Message {
    zbus::Message::method_call(handle, "Close")
        .destination(LOCKDOWN_NAME)
        .interface("org.freedesktop.impl.portal.Request")
        .build(&())
        .unwrap()
}

/// The response, or the error's name.
fn ask(conn: &Connection, handle: &str) -> Result<u32, String> {
    let options = HashMap::<String, OwnedVariant>::new();
    let handle = OwnedObjectPath::try_from(handle).unwrap();
    let body = (handle, "a.b", "", "Title", "", "Body", options);
    zbus::block_on(conn.call_method(
        Some(LOCKDOWN_NAME),
        LOCKDOWN_PATH,
        Some(ACCESS_IFACE),
        "AccessDialog",
        &body,
    ))
    .map(|reply| {
        reply
            .body()
            .deserialize::<(u32, HashMap<String, OwnedVariant>)>()
            .unwrap()
            .0
    })
    .map_err(error_name)
}

fn close(conn: &Connection, handle: &str) -> Result<(), String> {
    zbus::block_on(conn.call_method(
        Some(LOCKDOWN_NAME),
        handle,
        Some("org.freedesktop.impl.portal.Request"),
        "Close",
        &(),
    ))
    .map(drop)
    .map_err(error_name)
}

fn error_name(e: zbus::Error) -> String {
    let text = match &e {
        zbus::Error::MethodError(name, ..) => name.to_string(),
        other => other.to_string(),
    };
    text.split(": ").next().unwrap_or_default().to_owned()
}

#[test]
fn only_the_two_portals_are_passed_on_and_only_0_and_1_answer() {
    let Some(f) = Fixture::new() else { return };
    let stranger = f.caller(None);
    assert_eq!(ask(&stranger, "/r/1"), Err(DENIED.into()));
    assert!(f.events.try_recv().is_err(), "the stranger reached GTK");
    for name in [DESKTOP, ACCOUNTS] {
        let portal = f.caller(Some(name));
        for (answer, expected) in [(0, Ok(0)), (1, Ok(1)), (2, Err(FAILED.to_owned()))] {
            f.answer(answer);
            assert_eq!(ask(&portal, "/r/2"), expected, "{name} {answer}");
            assert_eq!(f.event(), "asked Title");
        }
        zbus::block_on(portal.release_name(name)).unwrap();
    }
    // No GTK backend: an error, never a refusal.
    let portal = f.caller(Some(DESKTOP));
    zbus::block_on(f.gtk.release_name(GTK)).unwrap();
    assert_eq!(ask(&portal, "/r/3"), Err(FAILED.into()));
}

#[test]
fn close_reaches_the_open_gtk_request_and_only_from_its_caller() {
    let Some(f) = Fixture::new() else { return };
    f.answer(WAIT);
    let portal = f.caller(Some(DESKTOP));
    let asking = portal.clone();
    let call = std::thread::spawn(move || ask(&asking, "/r/open"));
    assert_eq!(f.event(), "asked Title");
    let other = f.caller(Some(ACCOUNTS));
    assert_eq!(close(&other, "/r/open"), Err(DENIED.into()));
    assert!(f.events.try_recv().is_err(), "another's Close reached GTK");
    assert_eq!(close(&portal, "/r/open"), Ok(()));
    assert_eq!(f.event(), "close");
    assert_eq!(call.join().unwrap(), Err(FAILED.into()));
    assert!(close(&portal, "/r/open").is_err(), "nothing is left of it");
}

#[test]
fn a_close_sent_right_after_the_call_ends_it() {
    let Some(f) = Fixture::new() else { return };
    f.answer(WAIT);
    let portal = f.caller(Some(DESKTOP));
    for n in 0..20 {
        let handle = format!("/r/early{n}");
        // Both are sent before either is answered, as the frontend may.
        let (dialog, close) = (dialog(&handle), close_message(&handle));
        let mut replies = zbus::MessageStream::from(&portal);
        zbus::block_on(portal.send(&dialog)).unwrap();
        zbus::block_on(portal.send(&close)).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        let (mut ended, mut closed) = (None, None);
        while ended.is_none() || closed.is_none() {
            let message = zbus::block_on(futures_lite::future::or(replies.next(), async {
                async_io::Timer::at(end).await;
                None
            }))
            .unwrap_or_else(|| panic!("{handle} stays open"))
            .unwrap();
            let serial = message.header().reply_serial();
            let outcome = match message.message_type() {
                zbus::message::Type::Error => {
                    Err(message.header().error_name().unwrap().to_string())
                }
                _ => Ok(()),
            };
            if serial == Some(dialog.primary_header().serial_num()) {
                ended = Some(outcome);
            } else if serial == Some(close.primary_header().serial_num()) {
                closed = Some(outcome);
            }
        }
        assert_eq!(closed, Some(Ok(())), "{handle}");
        assert_eq!(ended, Some(Err(FAILED.into())), "{handle}");
    }
}

/// A caller that may not ask, or the other portal, takes the handle of an open question and
/// closes it there.
#[test]
fn nobody_closes_anothers_question_by_asking_at_its_handle() {
    let Some(f) = Fixture::new() else { return };
    f.answer(WAIT);
    let portal = f.caller(Some(DESKTOP));
    let asking = portal.clone();
    let call = std::thread::spawn(move || ask(&asking, "/r/victim"));
    assert_eq!(f.event(), "asked Title");
    for (other, refusal) in [(f.caller(None), DENIED), (f.caller(Some(ACCOUNTS)), FAILED)] {
        let dialog = dialog("/r/victim");
        let mut replies = zbus::MessageStream::from(&other);
        zbus::block_on(other.send(&dialog)).unwrap();
        zbus::block_on(other.send(&close_message("/r/victim"))).unwrap();
        let serial = Some(dialog.primary_header().serial_num());
        let refused = loop {
            let message = zbus::block_on(replies.next()).unwrap().unwrap();
            if message.header().reply_serial() == serial {
                break message.header().error_name().map(ToString::to_string);
            }
        };
        assert_eq!(refused, Some(refusal.to_owned()));
        let heard = f.events.recv_timeout(Duration::from_millis(500));
        assert!(heard.is_err(), "GTK heard {heard:?}");
    }
    assert_eq!(close(&portal, "/r/victim"), Ok(()));
    assert_eq!(f.event(), "close");
    assert_eq!(call.join().unwrap(), Err(FAILED.into()));
}

fn libexec(name: &str) -> Option<PathBuf> {
    std::env::var_os("TUNA_XDG_LIBEXEC")
        .map(PathBuf::from)
        .into_iter()
        .chain(["/usr/libexec".into(), "/usr/lib".into()])
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

fn wait_for_name(conn: &Connection, name: &str) {
    let bus = zbus::block_on(zbus::fdo::DBusProxy::new(conn)).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while !zbus::block_on(bus.name_has_owner(name.try_into().unwrap())).unwrap() {
        assert!(Instant::now() < end, "{name} never appeared");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `AccessCamera` through the frontend; the response its request gets.
fn camera(app: &Connection) -> u32 {
    zbus::block_on(async {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.portal.Request")
            .member("Response")
            .build()
            .unwrap();
        let mut responses = zbus::MessageStream::for_match_rule(rule, app, None)
            .await
            .unwrap();
        app.call_method(
            Some(DESKTOP),
            LOCKDOWN_PATH,
            Some("org.freedesktop.portal.Camera"),
            "AccessCamera",
            &(HashMap::<String, OwnedVariant>::new(),),
        )
        .await
        .expect("the frontend exports Camera");
        let message = responses.next().await.unwrap().unwrap();
        message
            .body()
            .deserialize::<(u32, HashMap<String, OwnedVariant>)>()
            .unwrap()
            .0
    })
}

/// What the permission store has for the camera, `None` when nothing was saved.
fn saved(app: &Connection) -> Option<Vec<String>> {
    let reply = zbus::block_on(app.call_method(
        Some(STORE),
        STORE_PATH,
        Some(STORE),
        "Lookup",
        &("devices", "camera"),
    ));
    let permissions = reply
        .ok()?
        .body()
        .deserialize::<(HashMap<String, Vec<String>>, OwnedVariant)>()
        .unwrap()
        .0;
    let mut values: Vec<String> = permissions.into_values().flatten().collect();
    values.sort();
    (!values.is_empty()).then_some(values)
}

#[test]
fn the_shipped_routing_asks_through_the_frontend() {
    let (Some(frontend), Some(store)) = (
        libexec("xdg-desktop-portal"),
        libexec("xdg-permission-store"),
    ) else {
        return skip("no xdg-desktop-portal");
    };
    let Some(f) = Fixture::new() else { return };
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let portals = f.home.path().join("portals");
    std::fs::create_dir(&portals).unwrap();
    for file in [
        "share/xdg-desktop-portal/portals/tuna.portal",
        "packaging/marlin/tuna-portals.conf",
    ] {
        let file = repo.join(file);
        std::fs::copy(&file, portals.join(file.file_name().unwrap())).unwrap();
    }
    let spawn = |program: &Path| {
        let child = Command::new(program)
            .env("DBUS_SESSION_BUS_ADDRESS", &f.address)
            .env("XDG_DESKTOP_PORTAL_DIR", &portals)
            .env("XDG_CURRENT_DESKTOP", "Tuna")
            .env("HOME", f.home.path())
            .env("XDG_DATA_HOME", f.home.path())
            .env("XDG_CONFIG_HOME", f.home.path())
            .env("XDG_RUNTIME_DIR", f.home.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Kill(child)
    };
    let app = f.caller(None);
    let _store = spawn(&store);
    wait_for_name(&app, STORE);
    let _frontend = spawn(&frontend);
    wait_for_name(&app, DESKTOP);

    // Escape and closing the GTK dialog answer 2.
    f.answer(2);
    assert_ne!(camera(&app), 0);
    assert!(f.event().starts_with("asked "));
    assert_eq!(saved(&app), None, "G-ACCESS-GTK-ESCAPE");
    for (answer, response, entry) in [(0, 0, "yes"), (1, 2, "no")] {
        f.answer(answer);
        let got = camera(&app);
        assert!(f.event().starts_with("asked "));
        assert_eq!(saved(&app), Some(vec![entry.to_owned()]));
        assert_eq!(got == 0, response == 0);
        zbus::block_on(app.call_method(
            Some(STORE),
            STORE_PATH,
            Some(STORE),
            "Delete",
            &("devices", "camera"),
        ))
        .unwrap();
    }
    drop(f.lockdown);
}
