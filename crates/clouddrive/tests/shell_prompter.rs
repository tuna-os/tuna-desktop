//! The service with the shell's share prompter and the compositor, none of
//! them stood in for (ADR 0020, #3383). `scripts/tuna-share-confirm-proof`
//! runs this binary as `tuna-clouddrive`, installed root-owned beside
//! `tuna-shell-gtk` and `tuna-compositor`, in a session whose compositor is on
//! the DRM backend. So the service's and the shell's checks of each other run
//! unchanged, and the keys that answer the dialog are those of a uinput
//! keyboard. Only the server, Online Accounts and logind are stand-ins, and
//! sending is turned on in process: the shipped service has no switch for it.
//! Without `TUNA_REQUIRE_SHARE_CONFIRM=1`, which that script sets, both tests
//! skip.

mod support;

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{sleep, JoinHandle};
use std::time::{Duration, Instant};

use futures_lite::StreamExt;
use support::bus::call;
use support::goa::{Account, Goa};
use support::webdav::{DavServer, SHARES};
use support::{wait_until, FAST};
use tuna_clouddrive::accounts::{self, Following};
use tuna_clouddrive::service::{self, Confirmation, Syncing};
use zbus::connection::Builder;
use zbus::{Connection, MessageStream, OwnedVariant};

const IDENTITY: &str = "org.tuna.Shell.Identity";
const PROMPTER: &str = "org.tuna.Shell.SharePrompter";
/// The service waits this long after every dialog.
const QUIET: Duration = Duration::from_secs(11);
/// Longer than the dialog takes to appear and to accept a press.
const SETTLE: Duration = Duration::from_secs(4);

fn session() -> Connection {
    let builder = Builder::session();
    let builder = builder.method_timeout(Duration::from_secs(60));
    zbus::block_on(builder.build()).unwrap()
}

fn owned(connection: &Connection, name: &str) -> bool {
    let reply = zbus::block_on(connection.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "NameHasOwner",
        &(name,),
    ));
    reply.unwrap().body().deserialize().unwrap()
}

/// The real service with sending on, over one Nextcloud account whose server
/// is the WebDAV test server.
struct Service {
    server: DavServer,
    client: Connection,
    file: String,
    _goa: Goa,
    _service: Connection,
    _syncing: Syncing,
    _following: Following,
    _dir: tempfile::TempDir,
}

impl Service {
    fn start() -> Self {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
        let client = session();
        wait_until("the compositor's identity name", || {
            owned(&client, IDENTITY)
        });
        let server = DavServer::with(&[("docs/a.txt", "current")]);
        server.set_file_id("4711");
        server.set_shares("docs/a.txt", &[]);
        server.set_sharees(&[(0, "bob", "Bob", true)]);
        let goa = Goa::start(&address, &[Account::nextcloud("account_1", &server)]);
        let dir = tempfile::tempdir().unwrap();
        let (home, state) = (dir.path().join("home"), dir.path().join("state"));
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&state).unwrap();
        // The checks and the times are those of the installed service.
        let confirmation = Confirmation {
            send_share_changes: true,
            ..Confirmation::default()
        };
        let builder = Builder::session();
        let builder = builder.method_timeout(Duration::from_secs(300));
        let builder = service::serve_with_confirmation(builder, Vec::new(), confirmation);
        let service = zbus::block_on(builder.build()).unwrap();
        let syncing = zbus::block_on(service::start_syncing(&service, FAST)).unwrap();
        let following = accounts::follow(&service, &home, &state, Duration::from_millis(20));
        let following = zbus::block_on(following).unwrap();
        let file = home.canonicalize().unwrap().join("Nextcloud/docs/a.txt");
        let file = file.to_str().unwrap().to_owned();
        wait_until("the file", || {
            call::<_, String>(&client, "GetState", &(&file,)).is_ok()
        });
        Self {
            server,
            client,
            file,
            _goa: goa,
            _service: service,
            _syncing: syncing,
            _following: following,
            _dir: dir,
        }
    }

    /// Asks, from a thread, to share the file with Bob for viewing.
    fn ask(&self) -> JoinHandle<Result<(), String>> {
        let (client, file) = (self.client.clone(), self.file.clone());
        std::thread::spawn(move || call(&client, "RequestShare", &(file, "person", "bob", "view")))
    }

    /// Each request that would change a share, without the server's address.
    fn changes(&self) -> Vec<String> {
        let changes = self.server.changes();
        changes.iter().map(|c| c.replace(SHARES, "")).collect()
    }
}

/// The answer to a request, which must come now: within [`wait_until`]'s
/// limit, far under the two minutes after which a dialog that nobody answers
/// declines by itself.
#[track_caller]
fn answer(asked: JoinHandle<Result<(), String>>) -> Result<(), String> {
    wait_until("the answer", || asked.is_finished());
    asked.join().unwrap()
}

#[track_caller]
fn refused(asked: JoinHandle<Result<(), String>>, name: &str) {
    let error = answer(asked).unwrap_err();
    let expected = format!("org.tuna.CloudDrive.Error.{name}: ");
    assert!(error.starts_with(&expected), "{error}");
}

/// The values of each `Confirm` on the bus, seen by a monitor, which can
/// neither answer a call nor change it.
type Asked = Arc<Mutex<Vec<HashMap<String, OwnedVariant>>>>;

fn watch_confirms() -> Asked {
    let asked = Asked::default();
    let monitor = session();
    let messages = MessageStream::from(&monitor);
    zbus::block_on(async {
        let proxy = zbus::fdo::MonitoringProxy::new(&monitor).await.unwrap();
        proxy.become_monitor(&[], 0).await.unwrap();
    });
    let seen = asked.clone();
    std::thread::spawn(move || {
        // A monitor may send nothing, so it must stay a monitor alone.
        let _monitor = monitor;
        let mut messages = messages;
        zbus::block_on(async {
            while let Some(Ok(message)) = messages.next().await {
                let header = message.header();
                if message.message_type() == zbus::message::Type::MethodCall
                    && header.member().is_some_and(|m| m.as_str() == "Confirm")
                {
                    let values = message.body().deserialize().unwrap();
                    seen.lock().unwrap().push(values);
                }
            }
        });
    });
    asked
}

fn text(values: &HashMap<String, OwnedVariant>, key: &str) -> String {
    String::try_from(values[key].try_clone().unwrap()).unwrap()
}

/// The command FIFO of `scripts/lib/tuna-uinput-keyboard.py`.
struct Keyboard(File);

impl Keyboard {
    fn open() -> Self {
        let fifo = std::env::var_os("TUNA_SHARE_PROOF_KEYS").unwrap();
        Self(File::options().write(true).open(fifo).unwrap())
    }

    /// Presses and releases one key, as the host's input.
    fn tap(&mut self, key: &str) {
        writeln!(self.0, "tap {key}").unwrap();
        sleep(Duration::from_millis(500));
    }
}

fn screen_saver<R>(client: &Connection, method: &str) -> R
where
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    let reply = zbus::block_on(client.call_method(
        Some("org.gnome.ScreenSaver"),
        "/org/gnome/ScreenSaver",
        Some("org.gnome.ScreenSaver"),
        method,
        &(),
    ));
    reply.unwrap().body().deserialize().unwrap()
}

/// Whether the session that the test needs is there.
fn required(test: &str) -> bool {
    let required = std::env::var("TUNA_REQUIRE_SHARE_CONFIRM").as_deref() == Ok("1");
    if !required {
        eprintln!("skipping {test}: needs TUNA_REQUIRE_SHARE_CONFIRM=1");
    }
    required
}

/// The line the proof script looks for: a skipped test passes too.
fn ran(test: &str) {
    println!("share confirm proof ran: {test}");
}

#[test]
fn host_input_on_the_confirming_button_sends_one_request_and_nothing_else_does() {
    let test = "host_input_on_the_confirming_button_sends_one_request_and_nothing_else_does";
    if !required(test) {
        return;
    }
    let mut keyboard = Keyboard::open();
    let service = Service::start();
    // A debug build drawn in software starts slowly.
    let deadline = Instant::now() + Duration::from_secs(90);
    while !owned(&service.client, PROMPTER) {
        assert!(
            Instant::now() < deadline,
            "not in time: the shell's prompter"
        );
        sleep(Duration::from_millis(100));
    }
    // The prompter refuses until it has read the lock and the session.
    sleep(Duration::from_secs(5));
    let confirms = watch_confirms();
    let shown = |count: usize| {
        wait_until("Confirm", || confirms.lock().unwrap().len() == count);
        sleep(SETTLE);
    };

    // Cancel has the focus, and Return presses it.
    let asked = service.ask();
    shown(1);
    // A prompter that shows no dialog answers no at once.
    assert!(!asked.is_finished(), "no dialog is open");
    keyboard.tap("enter");
    refused(asked, "Declined");
    assert_eq!(service.changes(), [""; 0]);
    sleep(QUIET);

    // Tab moves to the confirming button.
    let asked = service.ask();
    shown(2);
    assert!(!asked.is_finished(), "no dialog is open");
    keyboard.tap("tab");
    assert_eq!(service.changes(), [""; 0]);
    keyboard.tap("enter");
    assert_eq!(answer(asked), Ok(()));
    let sent = ["POST  path=docs%2Fa.txt&shareType=0&shareWith=bob&permissions=1"];
    assert_eq!(service.changes(), sent);
    {
        // What the dialog was given is what was sent.
        let confirms = confirms.lock().unwrap();
        let values = &confirms[1];
        for (key, value) in [
            ("operation", "share"),
            ("file-name", "a.txt"),
            ("recipient-kind", "person"),
            ("recipient-id", "bob"),
            ("new-access", "view"),
        ] {
            assert_eq!(text(values, key), value, "{key}");
        }
    }
    sleep(QUIET);

    // Locked, the prompter refuses at once, with no dialog for the keys.
    screen_saver::<()>(&service.client, "Lock");
    wait_until("the lock", || {
        screen_saver::<bool>(&service.client, "GetActive")
    });
    let asked = service.ask();
    wait_until("Confirm", || confirms.lock().unwrap().len() == 3);
    refused(asked, "Declined");
    keyboard.tap("tab");
    keyboard.tap("enter");
    sleep(SETTLE);
    assert_eq!(service.changes(), sent);
    ran(test);
}

/// A prompter that says yes to everything, which the compositor's shell did not
/// declare.
struct Yes(Arc<AtomicUsize>);

#[zbus::interface(name = "org.tuna.Shell.SharePrompter1")]
impl Yes {
    fn confirm(&self, _values: HashMap<String, OwnedVariant>) -> bool {
        self.0.fetch_add(1, Ordering::SeqCst);
        true
    }
}

/// Run in a session whose compositor supervises no shell.
#[test]
fn a_missing_or_unchecked_prompter_sends_nothing() {
    let test = "a_missing_or_unchecked_prompter_sends_nothing";
    if !required(test) {
        return;
    }
    let service = Service::start();
    assert!(!owned(&service.client, PROMPTER));
    refused(service.ask(), "NoConfirmation");

    let asked = Arc::<AtomicUsize>::default();
    let builder = Builder::session().name(PROMPTER);
    let builder = builder.serve_at("/org/tuna/Shell/SharePrompter", Yes(asked.clone()));
    let _prompter = zbus::block_on(builder.build()).unwrap();
    refused(service.ask(), "NoConfirmation");

    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert_eq!(service.changes(), [""; 0]);
    ran(test);
}
