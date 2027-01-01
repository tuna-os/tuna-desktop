//! `org.tuna.CloudDrive1` on a private bus, over the mock remote and, in some
//! tests, over the WebDAV engine and a test server (G-CLOUDDRIVE-WEBDAV,
//! G-CLOUDDRIVE-PLACEHOLDER, G-CLOUDDRIVE-PIN, G-CLOUDDRIVE-CONFLICT,
//! G-CLOUDDRIVE-RESTART, G-CLOUDDRIVE-NEWFILE, G-CLOUDDRIVE-WEB-URL,
//! G-CLOUDDRIVE-VERSIONS, G-CLOUDDRIVE-WEBDAV-VERSIONS, G-CLOUDDRIVE-SHARES,
//! G-CLOUDDRIVE-RESTORE, G-CLOUDDRIVE-WEBDAV-RESTORE,
//! G-CLOUDDRIVE-WEB-ONLY, G-CLOUDDRIVE-FILES-MENU, G-CLOUDDRIVE-STATUS,
//! G-CLOUDDRIVE-FILES-VERSIONS, G-CLOUDDRIVE-FILES-EMBLEMS,
//! G-CLOUDDRIVE-SCHEDULE, G-CLOUDDRIVE-AUTO-PAUSE, G-CLOUDDRIVE-ACCOUNT,
//! G-CLOUDDRIVE-ACCOUNT-LIVE, G-CLOUDDRIVE-HELD, G-CLOUDDRIVE-SHARE-SEND), and
//! the built `tuna-clouddrive` as a child
//! process (G-CLOUDDRIVE-SERVICE). The Files menu test needs `/usr/bin/python3`
//! with PyGObject, and fails without.

mod support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use futures_lite::{future, StreamExt};
use support::bus::{call, connect, Bus};
use support::goa::{Account, Goa};
use support::https::Https;
use support::shell::{Answer, Offer, Shell, Values};
use support::system::{self, NetworkManager, OddNetworkManager, OldPowerProfiles, PowerProfiles};
use support::webdav::{
    ocs, respond as dav_respond, status as dav_status, DavServer, Received, DAV_ROOT, SHAREES,
    SHARES,
};
use support::{give_it_time, wait_until, MockRemote, FAST, ONCE};
use tuna_clouddrive::accounts;
use tuna_clouddrive::drive::Drive;
use tuna_clouddrive::engine::{Access, Engine, ShareKind};
use tuna_clouddrive::schedule::Schedule;
use tuna_clouddrive::service::{self, Confirmation, Folder, Following, Role, Syncing};
use zbus::Connection;

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/support/write_executable.rs"
));

struct Session<E = MockRemote> {
    root: String,
    remote: Arc<E>,
    client: Connection,
    /// `None` while the service is stopped.
    server: Option<Connection>,
    /// What the service follows as the system bus, once it does.
    system: RefCell<Option<Connection>>,
    bus: Bus,
    dir: tempfile::TempDir,
}

impl Session {
    fn start(files: &[(&str, &str)]) -> Self {
        Self::over(MockRemote::with(files))
    }
}

impl<E: Engine + 'static> Session<E> {
    fn over(remote: Arc<E>) -> Self {
        Self::holding(remote, &[])
    }

    /// As `over`, with files in the folder before the drive opens it for the
    /// first time, so that it holds them.
    fn holding(remote: Arc<E>, local: &[(&str, &str)]) -> Self {
        let bus = Bus::start();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("root")).unwrap();
        for (name, content) in local {
            std::fs::write(dir.path().join("root").join(name), content).unwrap();
        }
        let client = zbus::block_on(connect(&bus.address).build()).unwrap();
        let mut session = Self {
            root: String::new(),
            remote,
            client,
            server: None,
            system: RefCell::default(),
            bus,
            dir,
        };
        let drive = session.open_drive();
        drive.refresh(&|_| {}).unwrap();
        session.serve(drive);
        let folders: Vec<(String, String)> = session.call("ListFolders", &()).unwrap();
        let [(name, root)] = folders.as_slice() else {
            panic!("expected one folder, got {folders:?}");
        };
        assert_eq!(name, "Mock Drive");
        session.root = root.clone();
        session
    }

    fn open_drive(&self) -> Drive {
        let path = |name| self.dir.path().join(name);
        let (root, store) = (path("root"), path("store.json"));
        Drive::with_store(&root, self.remote.clone(), &store, "mock").unwrap()
    }

    fn serve(&mut self, drive: Drive) {
        // Served before the connection is built: an object added afterwards
        // could miss the first call.
        self.serve_folder(Folder::new("Mock Drive", drive));
    }

    fn serve_folder(&mut self, folder: Folder) {
        let builder = service::serve(connect(&self.bus.address), vec![folder]);
        self.server = Some(zbus::block_on(builder.build()).unwrap());
    }

    fn start_syncing(&self, schedule: Schedule) -> Syncing {
        let server = self.server.as_ref().unwrap();
        zbus::block_on(service::start_syncing(server, schedule)).unwrap()
    }

    /// Ends the service and waits until its drive is gone too.
    fn stop(&mut self) {
        let server = self.server.take().unwrap();
        zbus::block_on(server.graceful_shutdown());
        self.wait_for_the_drive_to_go();
    }

    fn wait_for_the_drive_to_go(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        // The drive holds the only other reference.
        while Arc::strong_count(&self.remote) > 1 {
            assert!(Instant::now() < deadline, "the drive outlives its service");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.root)
    }

    fn call<B, R>(&self, method: &str, body: &B) -> Result<R, String>
    where
        B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        call(&self.client, method, body)
    }

    fn state(&self, name: &str) -> String {
        self.call("GetState", &(self.path(name),)).unwrap()
    }

    fn pin(&self, name: &str) -> Result<(), String> {
        self.call("Pin", &(self.path(name),))
    }

    fn status(&self) -> (String, u32) {
        self.call("GetStatus", &()).unwrap()
    }

    fn set_paused(&self, paused: bool) {
        self.call::<_, ()>("SetPaused", &(paused,)).unwrap();
    }

    /// Calls Pin and returns the signals about files it caused, up to the
    /// item's final `synced`: (member, first argument, second argument).
    fn signals_of_pin(&self, name: &str) -> Vec<(String, String, String)> {
        zbus::block_on(async {
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface("org.tuna.CloudDrive1")
                .build()
                .unwrap();
            let mut stream = zbus::MessageStream::for_match_rule(rule, &self.client, None)
                .await
                .unwrap();
            self.client
                .call_method(
                    Some("org.tuna.CloudDrive"),
                    "/org/tuna/CloudDrive",
                    Some("org.tuna.CloudDrive1"),
                    "Pin",
                    &(self.path(name),),
                )
                .await
                .unwrap();
            let collect = async {
                let mut seen = Vec::new();
                loop {
                    let message = stream.next().await.unwrap().unwrap();
                    let member = message.header().member().unwrap().to_string();
                    if member == "StatusChanged" {
                        continue;
                    }
                    let (first, second): (String, String) = message.body().deserialize().unwrap();
                    let last = first == self.path(name) && second == "synced";
                    seen.push((member, first, second));
                    if last {
                        return seen;
                    }
                }
            };
            let timeout = async {
                blocking::unblock(|| std::thread::sleep(Duration::from_secs(10))).await;
                panic!("no final state signal");
            };
            future::or(collect, timeout).await
        })
    }
}

#[test]
fn a_placeholder_is_online_only_over_the_bus() {
    let session = Session::start(&[("docs/a.txt", "one")]);
    assert_eq!(session.state("docs/a.txt"), "online-only");
    assert!(!std::path::Path::new(&session.path("docs/a.txt")).exists());

    let error = |result: Result<String, String>| result.unwrap_err();
    let state = |path: String| session.call::<_, String>("GetState", &(path,));
    assert!(error(state(session.path("missing"))).starts_with("org.tuna.CloudDrive.Error.NotFound"));
    for path in [
        "/etc/passwd".to_owned(),
        session.path("../up"),
        "docs/a.txt".to_owned(),
    ] {
        assert!(error(state(path)).starts_with("org.tuna.CloudDrive.Error.InvalidPath"));
    }
}

/// The `PinnedChanged` signals not read yet.
fn pinned_signals(stream: &mut zbus::MessageStream) -> Vec<(String, bool)> {
    let mut seen = Vec::new();
    while let Some(message) = zbus::block_on(future::poll_once(stream.next())) {
        let message = message.unwrap().unwrap();
        seen.push(message.body().deserialize().unwrap());
    }
    seen
}

#[test]
fn pin_keeps_content_offline_and_free_up_space_drops_it_over_the_bus() {
    let mut session = Session::start(&[("docs/a.txt", "one"), ("b.txt", "two")]);
    let file = session.path("docs/a.txt");
    let pinned = |session: &Session| session.call::<_, Vec<String>>("ListPinned", &()).unwrap();
    let mut changed = signals_of(&session.client, "PinnedChanged");
    assert!(pinned(&session).is_empty());
    let signals = session.signals_of_pin("docs/a.txt");
    let state = |state: &str| ("ItemStateChanged".into(), file.clone(), state.into());
    assert_eq!(signals, [state("syncing"), state("synced")]);
    wait_until("the pin", || pinned(&session) == [file.clone()]);
    give_it_time();
    assert_eq!(pinned_signals(&mut changed), [(file.clone(), true)]);
    // A file that is synced already changes no state, only the flag, and only
    // once.
    session.pin("b.txt").unwrap();
    let other = session.path("b.txt");
    assert_eq!(pinned(&session), [other.clone(), file.clone()]);
    session.call::<_, ()>("FreeUpSpace", &(&other,)).unwrap();
    session.pin("docs/a.txt").unwrap();
    assert_eq!(
        pinned_signals(&mut changed),
        [(other.clone(), true), (other.clone(), false)]
    );
    // A failed Pin leaves the flag as it was.
    session.remote.set_offline(true);
    session.pin("b.txt").unwrap_err();
    assert_eq!(pinned(&session), std::slice::from_ref(&file));
    assert_eq!(pinned_signals(&mut changed), []);
    session.remote.set_offline(false);

    session.remote.set_offline(true);
    assert_eq!(session.state("docs/a.txt"), "synced");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");
    session.remote.set_offline(false);

    // Unsynced changes are refused, then synced and dropped.
    std::fs::write(&file, "mine").unwrap();
    let free = || session.call::<_, ()>("FreeUpSpace", &(file.as_str(),));
    let refused = free().unwrap_err();
    assert!(
        refused.starts_with("org.tuna.CloudDrive.Error.UnsyncedChanges"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    session.pin("docs/a.txt").unwrap();
    free().unwrap();
    assert_eq!(session.state("docs/a.txt"), "online-only");
    assert!(!std::path::Path::new(&file).exists());
    assert_eq!(session.remote.read("docs/a.txt").unwrap(), "mine");
    assert!(pinned(&session).is_empty());
    assert_eq!(pinned_signals(&mut changed), [(file.clone(), false)]);

    // A pin outlasts the service, and is no change when it is back.
    session.pin("docs/a.txt").unwrap();
    session.stop();
    pinned_signals(&mut changed);
    let drive = session.open_drive();
    session.serve(drive);
    assert_eq!(pinned(&session), std::slice::from_ref(&file));
    assert_eq!(pinned_signals(&mut changed), []);

    // A whole folder is kept and freed, and listed and signalled itself.
    session.call::<_, ()>("FreeUpSpace", &(&file,)).unwrap();
    pinned_signals(&mut changed);
    let folder = session.path("docs");
    session.call::<_, ()>("Pin", &(&folder,)).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    assert_eq!(pinned(&session), [folder.clone(), file.clone()]);
    assert_eq!(
        pinned_signals(&mut changed),
        [(folder.clone(), true), (file.clone(), true)]
    );
    session.call::<_, ()>("FreeUpSpace", &(&folder,)).unwrap();
    assert!(pinned(&session).is_empty());
    assert!(!std::path::Path::new(&file).exists());
    assert_eq!(
        pinned_signals(&mut changed),
        [(folder.clone(), false), (file.clone(), false)]
    );
    let root = session.root.clone();
    let refused = session.call::<_, ()>("Pin", &(&root,)).unwrap_err();
    assert!(
        refused.starts_with("org.tuna.CloudDrive.Error.InvalidPath"),
        "{refused}"
    );
    session.pin("docs/a.txt").unwrap();
    pinned_signals(&mut changed);

    // The sync that finds it deleted on the server drops the pin.
    session.remote.remove("docs/a.txt");
    let _syncing = session.start_syncing(ONCE);
    wait_until("the pin to be dropped", || pinned(&session).is_empty());
    give_it_time();
    assert_eq!(pinned_signals(&mut changed), [(file, false)]);
}

#[test]
fn a_two_sided_change_keeps_both_files_and_signals_over_the_bus() {
    let session = Session::start(&[("docs/a.txt", "one")]);
    session.pin("docs/a.txt").unwrap();
    let file = session.path("docs/a.txt");
    let copy = session.path("docs/a (conflicted copy).txt");
    std::fs::write(&file, "mine").unwrap();
    session.remote.write("docs/a.txt", "theirs");
    let signals = session.signals_of_pin("docs/a.txt");
    assert!(
        signals.contains(&("ConflictCreated".into(), file.clone(), copy.clone())),
        "{signals:?}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "theirs");
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "mine");
}

#[test]
fn a_pin_survives_a_service_restart_over_the_bus() {
    let mut session = Session::start(&[("docs/a.txt", "one")]);
    session.pin("docs/a.txt").unwrap();
    session.stop();
    session.remote.write("docs/a.txt", "two");

    // The interface has no sync, and another Pin would hide a lost one.
    let drive = session.open_drive();
    let report = drive.sync(&|_| {}).unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    session.serve(drive);

    assert_eq!(session.state("docs/a.txt"), "synced");
    let file = session.path("docs/a.txt");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");
    let names: Vec<_> = std::fs::read_dir(session.path("docs"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["a.txt"]);

    // Still pinned: a lost file comes back.
    session.stop();
    std::fs::remove_file(&file).unwrap();
    let drive = session.open_drive();
    drive.sync(&|_| {}).unwrap();
    session.serve(drive);
    assert_eq!(session.state("docs/a.txt"), "synced");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");
}

#[test]
fn a_new_local_file_is_uploaded_and_synced_over_the_bus() {
    let mut session = Session::start(&[("docs/a.txt", "one")]);
    std::fs::create_dir(session.path("new")).unwrap();
    std::fs::write(session.path("new/b.txt"), "mine").unwrap();
    assert_eq!(session.state("new/b.txt"), "syncing");
    session.stop();

    // The interface has no sync.
    let drive = session.open_drive();
    let report = drive.sync(&|_| {}).unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    session.serve(drive);

    assert_eq!(session.state("new/b.txt"), "synced");
    assert_eq!(session.remote.read("new/b.txt").unwrap(), "mine");
    assert_eq!(session.state("docs/a.txt"), "online-only");
}

#[test]
fn a_web_address_is_returned_without_a_download_over_the_bus() {
    let session = Session::start(&[("docs/a.txt", "one"), ("b.txt", "two")]);
    let url = "https://drive.example/file/d/1/view";
    session.remote.set_web_url("docs/a.txt", url);
    let web_url = |path: String| session.call::<_, String>("GetWebUrl", &(path,));
    assert_eq!(web_url(session.path("docs/a.txt")).unwrap(), url);
    assert_eq!(session.state("docs/a.txt"), "online-only");
    assert!(!std::path::Path::new(&session.path("docs/a.txt")).exists());

    let refused = |path: String, name: &str| {
        let error = web_url(path).unwrap_err();
        let expected = format!("org.tuna.CloudDrive.Error.{name}: ");
        assert!(error.starts_with(&expected), "{error}");
    };
    refused(session.path("b.txt"), "NoWebUrl");
    refused(session.path("missing"), "NotFound");
    refused("/etc/passwd".to_owned(), "InvalidPath");
    session.remote.set_offline(true);
    refused(session.path("docs/a.txt"), "Offline");
}

#[test]
fn a_gvfs_location_of_the_account_has_the_web_address_over_the_bus() {
    let mut session = Session::start(&[("docs/a b.txt", "one"), ("c.txt", "two")]);
    let url = "https://drive.example/file/d/1/view";
    session.remote.set_web_url("docs/a b.txt", url);
    let locations = |session: &Session| session.call::<_, Vec<String>>("ListLocations", &());
    // A drive without an account has none.
    assert_eq!(locations(&session).unwrap(), [""; 0]);

    session.stop();
    let address = "https://cloud.example/remote.php/webdav";
    let drive = session.open_drive();
    drive.refresh(&|_| {}).unwrap();
    let folder = Folder::new("Mock Drive", drive);
    session.serve_folder(folder.with_location(address, "ada@example.com"));
    let base = "davs://ada%40example.com@cloud.example/remote.php/webdav/";
    assert_eq!(locations(&session).unwrap(), [base]);

    let web_url = |uri: &str| session.call::<_, String>("GetLocationWebUrl", &(uri,));
    assert_eq!(web_url(&format!("{base}docs/a%20b.txt")).unwrap(), url);
    // The same location, written another way.
    let other = "davs://ada%40example.com@CLOUD.example:443/remote.php/webdav/docs/a%20b.txt";
    assert_eq!(web_url(other).unwrap(), url);
    assert_eq!(session.state("docs/a b.txt"), "online-only");
    assert!(!std::path::Path::new(&session.path("docs/a b.txt")).exists());

    let refused = |uri: &str, name: &str| {
        let error = web_url(uri).unwrap_err();
        let expected = format!("org.tuna.CloudDrive.Error.{name}: ");
        assert!(error.starts_with(&expected), "{uri}: {error}");
        assert!(!error.contains("ada"), "{error}");
    };
    refused(&format!("{base}c.txt"), "NoWebUrl");
    refused(&format!("{base}missing"), "NotFound");
    let user = "ada%40example.com";
    let file = "cloud.example/remote.php/webdav/c.txt";
    for uri in [
        // Another account, server, protocol or part of the server.
        format!("davs://bob@{file}"),
        format!("davs://{file}"),
        format!("davs://{user}:secret@{file}"),
        format!("davs://{user}@other.example/remote.php/webdav/c.txt"),
        format!("davs://{user}@cloud.example:8443/remote.php/webdav/c.txt"),
        format!("dav://{user}@{file}"),
        format!("davs://{user}@cloud.example/remote.php/webdav2/c.txt"),
        format!("davs://{user}@cloud.example/remote.php/dav/files/ada/c.txt"),
        // Not one plain file below the location.
        base.to_owned(),
        format!("{base}docs/"),
        format!("{base}docs/../c.txt"),
        format!("{base}docs/%2E%2e/c.txt"),
        format!("{base}docs%2Fa%20b.txt"),
        format!("{base}docs\\c.txt"),
        format!("{base}c.txt?x=1"),
        format!("{base}c.txt#x"),
        format!("{base}%FF"),
        // Providers without an engine.
        "google-drive://ada@gmail.com/abc".to_owned(),
        "onedrive://ada@example.com/c.txt".to_owned(),
        "smb://cloud.example/share/c.txt".to_owned(),
    ] {
        refused(&uri, "InvalidPath");
    }
}

#[test]
fn the_versions_of_a_file_are_listed_without_a_download_over_the_bus() {
    let session = Session::start(&[("docs/a.txt", "one"), ("b.txt", "two"), ("c.gdoc", "x")]);
    let (old, new) = (
        ("v1", 1_700_000_000, 3),
        ("v2", 1_800_000_000, 5_000_000_000),
    );
    session.remote.set_versions("docs/a.txt", &[old, new]);
    session.remote.set_web_only("c.gdoc");
    type Versions = Vec<(String, i64, u64)>;
    let versions = |path: String| session.call::<_, Versions>("ListVersions", &(path,));
    let expected = [new, old].map(|(id, modified, size)| (id.to_owned(), modified, size));
    assert_eq!(versions(session.path("docs/a.txt")).unwrap(), expected);

    let refused = |path: String, name: &str| {
        let error = versions(path).unwrap_err();
        let expected = format!("org.tuna.CloudDrive.Error.{name}: ");
        assert!(error.starts_with(&expected), "{error}");
    };
    refused(session.path("b.txt"), "NoVersions");
    refused(session.path("missing"), "NotFound");
    refused("/etc/passwd".to_owned(), "InvalidPath");
    refused(session.path("c.gdoc"), "WebOnly");
    session.remote.set_offline(true);
    refused(session.path("docs/a.txt"), "Offline");

    assert_eq!(session.state("docs/a.txt"), "online-only");
    assert_eq!(session.remote.fetches(), 0);
    assert_eq!(std::fs::read_dir(&session.root).unwrap().count(), 0);
}

#[test]
fn a_web_only_item_opens_in_the_browser_and_is_never_downloaded_over_the_bus() {
    let mut session = Session::start(&[("docs/a.gdoc", "bytes")]);
    let url = "https://drive.example/document/d/1/edit";
    session.remote.set_web_url("docs/a.gdoc", url);
    session.remote.set_web_only("docs/a.gdoc");
    // The interface has no refresh.
    session.stop();
    let drive = session.open_drive();
    drive.refresh(&|_| {}).unwrap();
    session.serve(drive);

    let path = session.path("docs/a.gdoc");
    assert_eq!(session.state("docs/a.gdoc"), "web-only");
    let web_url: String = session.call("GetWebUrl", &(path.as_str(),)).unwrap();
    assert_eq!(web_url, url);
    let refused = session.pin("docs/a.gdoc").unwrap_err();
    assert!(
        refused.starts_with("org.tuna.CloudDrive.Error.WebOnly: "),
        "{refused}"
    );
    assert_eq!(session.state("docs/a.gdoc"), "web-only");
    // Nothing but the stand-in.
    assert_eq!(names(&session.path("docs")), ["a.gdoc.tuna-web"]);
}

fn names(folder: &str) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Keeps what it is asked to show.
struct Notifications(mpsc::Sender<String>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app: &str,
        _replaces: u32,
        _icon: &str,
        summary: &str,
        body: &str,
        _actions: Vec<String>,
        _hints: HashMap<String, zbus::OwnedVariant>,
        _timeout: i32,
    ) -> u32 {
        let _ = self.0.send(format!("{app}|{summary}|{body}"));
        1
    }
}

/// Runs `tuna-clouddrive open` with a `gio` of the test's own, and returns how
/// it ended, what it wrote to stderr and the arguments `gio` got.
fn open_with_fake_gio(session: &Session, path: &str) -> (ExitStatus, String, Option<String>) {
    let bin = session.dir.path().join("bin");
    let log = session.dir.path().join("gio.log");
    let _ = std::fs::remove_file(&log);
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", log.display());
    write_executable(&bin.join("gio"), &script);
    let search = std::env::var("PATH").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_tuna-clouddrive"))
        .args(["open", path])
        .current_dir(&session.root)
        .env("PATH", format!("{}:{search}", bin.display()))
        .env("DBUS_SESSION_BUS_ADDRESS", &session.bus.address)
        .output()
        .unwrap();
    let errors = String::from_utf8(output.stderr).unwrap();
    (output.status, errors, std::fs::read_to_string(log).ok())
}

/// A service whose drive has listed `docs/a.gdoc`, with a web address, and
/// `docs/b.gdoc`, without one, both web-only.
fn with_web_only_items(url: &str) -> Session {
    let mut session = Session::start(&[("docs/a.gdoc", "bytes"), ("docs/b.gdoc", "bytes")]);
    session.remote.set_web_url("docs/a.gdoc", url);
    for path in ["docs/a.gdoc", "docs/b.gdoc"] {
        session.remote.set_web_only(path);
    }
    // The interface has no refresh.
    session.stop();
    let drive = session.open_drive();
    drive.refresh(&|_| {}).unwrap();
    session.serve(drive);
    session
}

#[test]
fn a_stand_in_opens_in_the_browser_over_the_bus() {
    let url = "https://drive.example/document/d/1/edit?a=1&b=$(id)";
    let session = with_web_only_items(url);
    let path = session.path("docs/a.gdoc.tuna-web");
    let (status, errors, opened) = open_with_fake_gio(&session, &path);
    assert!(status.success(), "{errors}");
    assert_eq!(opened.unwrap(), format!("open\n{url}\n"));
    assert_eq!(errors, "");
    // A path relative to the current folder names the same file.
    let (status, errors, opened) = open_with_fake_gio(&session, "docs/a.gdoc.tuna-web");
    assert!(status.success(), "{errors}");
    assert_eq!(opened.unwrap(), format!("open\n{url}\n"));
    // Nothing was downloaded.
    assert_eq!(session.remote.fetches(), 0);
    assert_eq!(
        names(&session.path("docs")),
        ["a.gdoc.tuna-web", "b.gdoc.tuna-web"]
    );
}

#[test]
fn a_stand_in_that_cannot_be_opened_is_told_without_naming_it_over_the_bus() {
    let mut session = with_web_only_items("https://drive.example/a");
    let (shown, notifications) = mpsc::channel();
    let _server = zbus::block_on(
        connect(&session.bus.address)
            .name("org.freedesktop.Notifications")
            .serve_at("/org/freedesktop/Notifications", Notifications(shown))
            .build(),
    )
    .unwrap();
    let told =
        "Cloud Drives|Cannot open this item|Its page on the storage service could not be opened.";
    // No web address, and then no service, which is not started.
    for (name, stop) in [
        ("docs/b.gdoc.tuna-web", false),
        ("docs/a.gdoc.tuna-web", true),
    ] {
        let path = session.path(name);
        if stop {
            session.stop();
        }
        let (status, errors, opened) = open_with_fake_gio(&session, &path);
        assert_eq!(status.code(), Some(1), "{errors}");
        assert_eq!(opened, None);
        assert_eq!(errors, "tuna-clouddrive: cannot open this item\n");
        let notification = notifications.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(notification, told);
    }
}

#[test]
fn the_files_menu_opens_and_copies_the_web_address_over_the_bus() {
    let files = [("a.txt", "one"), ("b.gdoc", "bytes"), ("c.txt", "three")];
    let mut session = Session::start(&files);
    let urls = [
        ("a.txt", "https://drive.example/file/d/1/view"),
        ("b.gdoc", "https://drive.example/document/d/2/edit"),
    ];
    for (name, url) in urls {
        session.remote.set_web_url(name, url);
    }
    session.remote.set_web_only("b.gdoc");
    // The interface has no refresh.
    session.stop();
    let drive = session.open_drive();
    drive.refresh(&|_| {}).unwrap();
    session.serve(drive);
    let states = || (session.state("a.txt"), session.state("b.gdoc"));
    let before = ("online-only".to_owned(), "web-only".to_owned());
    assert_eq!(states(), before);

    // Beside the root, and with the root's path as a prefix.
    let outside = format!("{}2/a.txt", session.root);
    let manifest = env!("CARGO_MANIFEST_DIR");
    let output = Command::new("/usr/bin/python3")
        .arg(format!("{manifest}/tests/files_menu.py"))
        .arg(format!(
            "{manifest}/../../share/nautilus-python/extensions/tuna-clouddrive.py"
        ))
        .args([session.path("c.txt"), outside])
        .args(urls.map(|(name, _)| session.path(name)))
        .env("DBUS_SESSION_BUS_ADDRESS", &session.bus.address)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "needs PyGObject: {errors}");
    let seen: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(seen["outside"], serde_json::json!([]));
    for (name, url) in urls {
        let expected = serde_json::json!({
            "labels": ["Open in Browser", "Copy Link", "Version History…", "Sharing…"],
            "used": [["launch", url], ["copy", url]],
        });
        assert_eq!(seen["items"][session.path(name)], expected, "{name}");
    }
    assert_eq!(seen["no_page"], "This file has no web page.");
    assert_eq!(errors, "");

    // Nothing was downloaded.
    assert_eq!(states(), before);
    assert_eq!(names(&session.root), ["b.gdoc.tuna-web"]);
}

#[test]
fn the_files_menu_opens_and_copies_the_web_address_of_a_gvfs_location_over_the_bus() {
    let mut session = Session::start(&[("docs/a b.txt", "one"), ("c.txt", "two")]);
    let url = "https://drive.example/file/d/1/view";
    session.remote.set_web_url("docs/a b.txt", url);
    session.stop();
    let drive = session.open_drive();
    drive.refresh(&|_| {}).unwrap();
    let folder = Folder::new("Mock Drive", drive);
    let address = "https://cloud.example/remote.php/webdav";
    session.serve_folder(folder.with_location(address, "ada@example.com"));

    let server = "cloud.example/remote.php/webdav";
    let item = format!("davs://ada%40example.com@{server}/docs/a%20b.txt");
    let outside = format!("davs://bob@{server}/docs/a%20b.txt");
    let manifest = env!("CARGO_MANIFEST_DIR");
    let output = Command::new("/usr/bin/python3")
        .arg(format!("{manifest}/tests/files_menu.py"))
        .arg(format!(
            "{manifest}/../../share/nautilus-python/extensions/tuna-clouddrive.py"
        ))
        .args([&session.path("c.txt"), &outside, &item])
        .env("DBUS_SESSION_BUS_ADDRESS", &session.bus.address)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "needs PyGObject: {errors}");
    let seen: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(seen["outside"], serde_json::json!([]));
    let expected = serde_json::json!({
        "labels": ["Open in Browser", "Copy Link"],
        "used": [["launch", url], ["copy", url]],
    });
    assert_eq!(seen["items"][&item], expected);
    assert_eq!(errors, "");

    // Nothing was downloaded.
    assert_eq!(session.state("docs/a b.txt"), "online-only");
    assert!(!std::path::Path::new(&session.path("docs/a b.txt")).exists());
}

#[test]
fn the_files_menu_keeps_a_file_and_frees_its_space_over_the_bus() {
    let session = Session::start(&[
        ("remote.txt", "theirs"),
        ("folder/a.txt", "one"),
        ("folder/b.txt", "two"),
    ]);
    let path = session.path("new.txt");
    std::fs::write(&path, "mine").unwrap();
    session.pin("remote.txt").unwrap();
    let other = session.path("remote.txt");
    let manifest = env!("CARGO_MANIFEST_DIR");
    let output = Command::new("/usr/bin/python3")
        .arg(format!("{manifest}/tests/files_pin.py"))
        .arg(format!(
            "{manifest}/../../share/nautilus-python/extensions/tuna-clouddrive.py"
        ))
        .args([&path, &other, &session.path("folder")])
        .env("DBUS_SESSION_BUS_ADDRESS", &session.bus.address)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "needs PyGObject: {errors}");
    let seen: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    let labels = seen["labels"].as_array().unwrap();
    assert_eq!(
        labels[labels.len() - 2..],
        ["Always Keep on This Device", "Free Up Space"]
    );
    assert_eq!(seen["kept"], serde_json::json!(["synced", true]));
    // What is kept is not offered to be kept again, and is once it is freed.
    assert_eq!(seen["kept_items"], serde_json::json!(["Free Up Space"]));
    assert_eq!(seen["freed"], serde_json::json!(["online-only", false]));
    // The edit is refused by name, and the file stays.
    assert_eq!(
        seen["told"],
        serde_json::json!([[
            "Could not free up space",
            "This file has changes that are not synced yet, so its space was not freed. \
             Sync it first."
        ]])
    );
    // Several files: each has its call, and one refusal does not stop the rest.
    assert_eq!(seen["several"], serde_json::json!(["Free Up Space"]));
    assert_eq!(seen["both_kept"], serde_json::json!(["synced", "synced"]));
    assert_eq!(
        seen["both_freed"],
        serde_json::json!([true, "online-only", false])
    );
    assert_eq!(
        seen["told_several"],
        serde_json::json!([[
            "Could not free up all the space",
            "The space of some of the selected items may not have been freed. \
             Check them later and try again."
        ]])
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "edited again");
    // A folder: one call, which takes the files below it.
    assert_eq!(
        seen["folder"],
        serde_json::json!(["Always Keep on This Device", "Free Up Space"])
    );
    assert_eq!(
        seen["folder_kept"],
        serde_json::json!([["synced", "synced"], [true, true]])
    );
    assert_eq!(
        seen["folder_freed"],
        serde_json::json!([["online-only", "online-only"], [false, false]])
    );
    // The unsynced file stays, the other one is freed.
    assert_eq!(
        seen["folder_partly_freed"],
        serde_json::json!([true, false])
    );
    assert_eq!(
        seen["told_folder"],
        serde_json::json!([[
            "Could not free up all space of the folder",
            "The space of some files in this folder may not have been freed. \
             Check it later and try again."
        ]])
    );
    assert_eq!(
        std::fs::read_to_string(session.path("folder/a.txt")).unwrap(),
        "unsynced"
    );
    assert_eq!(errors, "");
}

#[test]
fn the_files_emblems_follow_the_state_over_the_bus() {
    let mut session = Session::start(&[("a.txt", "one"), ("b.txt", "two"), ("c.gdoc", "three")]);
    session.remote.set_web_only("c.gdoc");
    // The interface has no refresh.
    session.stop();
    let drive = session.open_drive();
    drive.refresh(&|_| {}).unwrap();
    session.serve(drive);
    session.pin("a.txt").unwrap();
    session.pin("b.txt").unwrap();
    std::fs::write(session.path("b.txt"), "edited").unwrap();
    std::fs::write(session.path("new.txt"), "mine").unwrap();
    let outside = format!("{}2.txt", session.root);
    std::fs::write(&outside, "other").unwrap();

    let [synced, edited, new, web] =
        ["a.txt", "b.txt", "new.txt", "c.gdoc.tuna-web"].map(|name| session.path(name));
    let manifest = env!("CARGO_MANIFEST_DIR");
    let output = Command::new("/usr/bin/python3")
        .arg(format!("{manifest}/tests/files_emblems.py"))
        .arg(format!(
            "{manifest}/../../share/nautilus-python/extensions/tuna-clouddrive.py"
        ))
        .args([&edited, &synced, &edited, &new, &web, &outside])
        .env("DBUS_SESSION_BUS_ADDRESS", &session.bus.address)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "needs PyGObject: {errors}");
    let seen: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    let done = serde_json::json!(["object-select-symbolic"]);
    let waiting = serde_json::json!(["view-refresh-symbolic"]);
    assert_eq!(seen["before"][&synced], done);
    assert_eq!(seen["before"][&edited], waiting);
    assert_eq!(seen["before"][&new], waiting);
    assert_eq!(
        seen["before"][&web],
        serde_json::json!(["web-browser-symbolic"])
    );
    assert_eq!(seen["before"][&outside], serde_json::json!([]));
    // ItemStateChanged had the plugin ask again.
    assert_eq!(seen["after"], done);
    assert_eq!(errors, "");
}

#[test]
fn the_files_menu_lists_and_restores_versions_over_the_bus() {
    let session = Session::start(&[("a.txt", "two"), ("b.txt", "two")]);
    for name in ["a.txt", "b.txt"] {
        session.remote.add_version(name, "v1", 1_700_000_000, "one");
        session.pin(name).unwrap();
    }
    let (synced, unsynced) = (session.path("a.txt"), session.path("b.txt"));
    std::fs::write(&unsynced, "edited").unwrap();

    let manifest = env!("CARGO_MANIFEST_DIR");
    let output = Command::new("/usr/bin/python3")
        .arg(format!("{manifest}/tests/version_history.py"))
        .arg(format!(
            "{manifest}/../../share/nautilus-python/extensions/tuna-clouddrive.py"
        ))
        .args([&synced, &unsynced])
        .env("DBUS_SESSION_BUS_ADDRESS", &session.bus.address)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "needs PyGObject: {errors}");
    let seen: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(seen[&synced]["versions"], 1);
    let said = |path: &str| seen[path]["said"].as_str().unwrap().to_owned();
    assert!(said(&synced).contains("was restored"), "{seen}");
    assert!(said(&unsynced).contains("not synced"), "{seen}");
    assert_eq!(errors, "");

    assert_eq!(std::fs::read_to_string(&synced).unwrap(), "one");
    assert_eq!(session.remote.read("a.txt").unwrap(), "one");
    assert_eq!(std::fs::read_to_string(&unsynced).unwrap(), "edited");
    assert_eq!(session.remote.read("b.txt").unwrap(), "two");
}

#[test]
fn the_files_menu_lists_shares_over_the_bus() {
    let session = Session::start(&[("a.txt", "one"), ("b.txt", "two"), ("c.txt", "three")]);
    session.remote.set_shares(
        "a.txt",
        &[
            (ShareKind::Person, Access::Edit, Some("<b>Bob</b>")),
            (ShareKind::PublicLink, Access::View, None),
        ],
    );
    session.remote.set_shares("b.txt", &[]);
    let (shared, empty, unshareable) = (
        session.path("a.txt"),
        session.path("b.txt"),
        session.path("c.txt"),
    );

    let manifest = env!("CARGO_MANIFEST_DIR");
    let output = Command::new("/usr/bin/python3")
        .arg(format!("{manifest}/tests/sharing.py"))
        .arg(format!(
            "{manifest}/../../share/nautilus-python/extensions/tuna-clouddrive.py"
        ))
        .args([&shared, &empty, &unshareable])
        .env("DBUS_SESSION_BUS_ADDRESS", &session.bus.address)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "needs PyGObject: {errors}");
    let seen: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(
        seen[&shared]["rows"],
        serde_json::json!([
            ["Person — can edit", "<b>Bob</b>"],
            ["Anyone with the link — can view", ""],
        ])
    );
    assert_eq!(seen[&empty]["rows"], serde_json::json!([]));
    for path in [&shared, &empty] {
        let summary = seen[path]["summary"].as_str().unwrap();
        assert!(summary.contains("Others may still have access"), "{seen}");
    }
    assert_eq!(
        seen[&unshareable],
        serde_json::json!({"failed": "Sharing is not available for this file."})
    );
    assert_eq!(errors, "");

    // Nothing was downloaded.
    assert_eq!(session.state("a.txt"), "online-only");
    assert_eq!(std::fs::read_dir(&session.root).unwrap().count(), 0);
}

#[test]
fn the_files_menu_sends_a_file_into_a_drive_over_the_bus() {
    let session = Session::start(&[("taken.txt", "theirs"), ("photos/a.jpg", "theirs")]);
    let outside = tempfile::tempdir().unwrap();
    let manifest = env!("CARGO_MANIFEST_DIR");
    let send = |name: &str| {
        let source = outside.path().join(name);
        std::fs::write(&source, "mine").unwrap();
        let output = Command::new("/usr/bin/python3")
            .arg(format!("{manifest}/tests/send.py"))
            .arg(format!(
                "{manifest}/../../share/nautilus-python/extensions/tuna-clouddrive.py"
            ))
            .arg(&source)
            .arg(&session.root)
            .env("DBUS_SESSION_BUS_ADDRESS", &session.bus.address)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "needs PyGObject: {errors}");
        assert_eq!(errors, "");
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "mine");
        let seen: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            seen["labels"],
            serde_json::json!(["Send to Cloud Drive…"]),
            "{seen}"
        );
        seen["said"].as_str().unwrap().to_owned()
    };

    // Only on the remote, so no file in the folder shows that the name is used.
    let refused = send("taken.txt");
    assert!(refused.contains("already taken"), "{refused}");
    assert_eq!(entries(Path::new(&session.root)), 0);
    // So is the name of a folder that is only online.
    assert_eq!(session.state("photos"), "folder");
    let refused = send("photos");
    assert!(refused.contains("already taken"), "{refused}");
    assert_eq!(entries(Path::new(&session.root)), 0);

    let said = send("new.txt");
    assert!(said.contains("uploads at a later sync"), "{said}");
    assert_eq!(session.remote.read("new.txt"), None);
    assert_eq!(entries(Path::new(&session.root)), 1);

    let _syncing = session.start_syncing(FAST);
    session.wait_for_upload("new.txt", "mine");
    assert_eq!(session.remote.read("taken.txt").unwrap(), "theirs");
}

#[test]
fn a_webdav_drive_syncs_over_the_bus() {
    let server = DavServer::with(&[("docs/a.txt", "one")]);
    let session = Session::over(Arc::new(server.engine()));
    let file = session.path("docs/a.txt");
    assert_eq!(session.state("docs/a.txt"), "online-only");

    session.pin("docs/a.txt").unwrap();
    assert_eq!(session.state("docs/a.txt"), "synced");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");

    // The interface has no sync, but Pin uploads a change.
    std::fs::write(&file, "mine").unwrap();
    assert_eq!(session.state("docs/a.txt"), "syncing");
    session.pin("docs/a.txt").unwrap();
    assert_eq!(server.read("docs/a.txt").unwrap(), "mine");
    assert_eq!(session.state("docs/a.txt"), "synced");
}

#[test]
fn the_versions_of_a_webdav_file_are_listed_over_the_bus() {
    let server = DavServer::with(&[("docs/a.txt", "current")]);
    server.set_file_id("4711");
    let (old, new) = (
        ("784111777", "Sun, 06 Nov 1994 08:49:37 GMT", 3),
        ("1445412480", "Wed, 21 Oct 2015 07:28:00 GMT", 5),
    );
    server.set_versions("docs/a.txt", &[old, new]);
    let session = Session::over(Arc::new(server.account_engine()));

    let path = session.path("docs/a.txt");
    let versions: Vec<(String, i64, u64)> = session.call("ListVersions", &(path,)).unwrap();
    let expected = [
        ("1445412480", 1_445_412_480, 5),
        ("784111777", 784_111_777, 3),
    ];
    let expected = expected.map(|(id, modified, size)| (id.to_owned(), modified, size));
    assert_eq!(versions, expected);

    assert_eq!(session.state("docs/a.txt"), "online-only");
    assert_eq!(std::fs::read_dir(&session.root).unwrap().count(), 0);
    server.each_request(|request| assert_eq!(request.method, "PROPFIND"));
}

type Shares = Vec<(String, String, String)>;

fn wire_shares(shares: &[(&str, &str, &str)]) -> Shares {
    let owned = |&(kind, access, name): &(&str, &str, &str)| {
        (kind.to_owned(), access.to_owned(), name.to_owned())
    };
    shares.iter().map(owned).collect()
}

#[test]
fn the_shares_of_a_webdav_file_are_listed_over_the_bus() {
    let server = DavServer::with(&[("docs/a.txt", "current")]);
    server.set_shares(
        "docs/a.txt",
        &[
            (0, 19, "Bob"),
            (1, 1, "Staff"),
            (3, 1, "s3cret"),
            (4, 1, ""),
        ],
    );
    let session = Session::over(Arc::new(server.account_engine()));
    // The drive lists the folder when it opens.
    let before = server.requests().len();

    let path = session.path("docs/a.txt");
    let shares: Shares = session.call("ListShares", &(path,)).unwrap();
    let expected = wire_shares(&[
        ("person", "edit", "Bob"),
        ("group", "view", "Staff"),
        ("public-link", "view", ""),
        ("other", "view", ""),
    ]);
    assert_eq!(shares, expected);

    assert_eq!(session.state("docs/a.txt"), "online-only");
    assert_eq!(std::fs::read_dir(&session.root).unwrap().count(), 0);
    let sent = server.requests().split_off(before);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("GET "), "{sent:?}");

    // The folder has no share, so the server would answer with an empty list.
    let before = server.requests().len();
    let error = session
        .call::<_, Shares>("ListShares", &(session.path("docs"),))
        .unwrap_err();
    assert!(
        error.starts_with("org.tuna.CloudDrive.Error.NotFound: "),
        "{error}"
    );
    assert_eq!(server.requests().len(), before);
}

type ShareIds = Vec<(String, String, String, String, String, String, i64)>;

#[test]
fn the_share_ids_of_a_webdav_file_are_listed_over_the_bus() {
    let server = DavServer::with(&[("docs/a.txt", "current")]);
    server.set_shares("docs/a.txt", &[(1, 3, "Staff"), (3, 1, "s3cret")]);
    let session = Session::over(Arc::new(server.account_engine()));
    let path = session.path("docs/a.txt");

    let shares: ShareIds = session.call("ListShareIds", &(path,)).unwrap();
    let row = |id: &str, kind: &str, access: &str, name: &str, label: &str| {
        let text = |text: &str| text.to_owned();
        (
            text(id),
            text(kind),
            text(access),
            text(name),
            text(label),
            text("Alice"),
            784_111_777,
        )
    };
    let expected = [
        row("7", "group", "edit", "Staff", "for 7"),
        row("8", "public-link", "view", "", "for 8"),
    ];
    assert_eq!(shares, expected);
    assert!(!format!("{shares:?}").contains("s3cret"));
    server.each_request(|request| assert!(matches!(&*request.method, "GET" | "PROPFIND")));
}

#[test]
fn recipients_of_a_webdav_drive_are_found_over_the_bus() {
    let server = DavServer::with(&[("docs/a.txt", "current")]);
    server.set_sharees(&[(1, "staff", "Staff", false), (0, "bob", "Bob", true)]);
    let session = Session::over(Arc::new(server.account_engine()));
    let path = session.path("docs/a.txt");
    let before = server.requests().len();

    let found: Shares = session
        .call("FindRecipients", &(path.clone(), "bo"))
        .unwrap();
    let expected = wire_shares(&[("person", "bob", "Bob"), ("group", "staff", "Staff")]);
    assert_eq!(found, expected);
    let sent = server.requests().split_off(before);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].starts_with("GET "), "{sent:?}");

    for query in ["b", "b "] {
        let error = session
            .call::<_, Shares>("FindRecipients", &(path.clone(), query))
            .unwrap_err();
        assert!(
            error.starts_with("org.tuna.CloudDrive.Error.Failed: "),
            "{error}"
        );
    }
    assert_eq!(server.requests().len(), before + 1);
}

#[test]
fn a_refused_listing_of_shares_is_named_over_the_bus() {
    let session = Session::start(&[("docs/a.txt", "one"), ("b.txt", "two")]);
    session.remote.set_shares(
        "docs/a.txt",
        &[(ShareKind::Person, Access::View, Some("s3cret\n"))],
    );
    let refused = |path: String, name: &str| {
        let error = session
            .call::<_, Shares>("ListShares", &(path,))
            .unwrap_err();
        let expected = format!("org.tuna.CloudDrive.Error.{name}: ");
        assert!(error.starts_with(&expected), "{error}");
        assert!(!error.contains("s3cret"), "{error}");
    };
    refused(session.path("docs/a.txt"), "Failed");
    refused(session.path("b.txt"), "NoSharing");
    refused(session.path("docs"), "NotFound");
    refused(session.path("missing"), "NotFound");
    refused("/etc/passwd".to_owned(), "InvalidPath");
    session.remote.set_offline(true);
    refused(session.path("docs/a.txt"), "Offline");
}

#[test]
fn a_version_is_restored_over_the_bus() {
    let session = Session::start(&[("a.txt", "two"), ("b.txt", "other"), ("c.gdoc", "x")]);
    session
        .remote
        .add_version("a.txt", "v1", 1_700_000_000, "one");
    session.remote.set_web_only("c.gdoc");
    let restore = |path: String, id: &str| session.call::<_, ()>("RestoreVersion", &(path, id));
    let refused = |path: String, id: &str, name: &str| {
        let error = restore(path, id).unwrap_err();
        let expected = format!("org.tuna.CloudDrive.Error.{name}: ");
        assert!(error.starts_with(&expected), "{error}");
        assert!(!error.contains("s3cret"), "{error}");
    };
    let file = session.path("a.txt");
    let local = || std::fs::read_to_string(&file).unwrap();

    refused(file.clone(), "s3cret", "NotFound");
    refused(session.path("b.txt"), "v1", "NoVersions");
    refused(session.path("c.gdoc"), "v1", "WebOnly");
    refused(session.path("missing"), "v1", "NotFound");
    refused("/etc/passwd".to_owned(), "v1", "InvalidPath");
    session.pin("a.txt").unwrap();
    std::fs::write(&file, "edited").unwrap();
    refused(file.clone(), "v1", "UnsyncedChanges");
    std::fs::write(&file, "two").unwrap();
    session.remote.set_offline(true);
    refused(file.clone(), "v1", "Offline");
    session.remote.set_offline(false);
    assert_eq!(local(), "two");
    assert_eq!(session.remote.read("a.txt").unwrap(), "two");

    restore(file.clone(), "v1").unwrap();
    assert_eq!(local(), "one");
    assert_eq!(session.remote.read("a.txt").unwrap(), "one");
    assert_eq!(session.state("a.txt"), "synced");
}

#[test]
fn a_webdav_version_is_restored_over_the_bus() {
    let server = DavServer::with(&[("docs/a.txt", "current")]);
    server.set_file_id("4711");
    let old = ("784111777", "Sun, 06 Nov 1994 08:49:37 GMT", 3);
    server.set_versions("docs/a.txt", &[old]);
    server.set_version_content("784111777", "old");
    let session = Session::over(Arc::new(server.account_engine()));
    session.pin("docs/a.txt").unwrap();

    let path = session.path("docs/a.txt");
    let body = (path.clone(), "784111777");
    session.call::<_, ()>("RestoreVersion", &body).unwrap();

    assert_eq!(server.read("docs/a.txt").unwrap(), "old");
    assert_eq!(std::fs::read_to_string(path).unwrap(), "old");
    assert_eq!(session.state("docs/a.txt"), "synced");
}

#[test]
fn an_engine_error_text_never_reaches_the_bus() {
    let session = Session::start(&[("a.txt", "one")]);
    session
        .remote
        .set_failure(Some("GET https://remote/?access_token=s3cret"));
    let error = session.pin("a.txt").unwrap_err();
    assert!(
        error.starts_with("org.tuna.CloudDrive.Error.Failed"),
        "{error}"
    );
    assert!(!error.contains("s3cret"), "{error}");
    assert_eq!(session.state("a.txt"), "error");
}

impl Session {
    fn held(&self) -> Vec<String> {
        self.call("ListHeld", &(self.root.as_str(),)).unwrap()
    }

    fn accept(&self, paths: &[String]) -> Result<(), String> {
        self.call("AcceptLocalFiles", &(self.root.as_str(), paths))
    }
}

const COPY: &str = "a (conflicted copy).txt";

/// The `HeldFilesChanged` signals of the service, from now on.
fn held_stream<E: Engine + 'static>(session: &Session<E>) -> zbus::MessageStream {
    signals_of(&session.client, "HeldFilesChanged")
}

/// The signals of the service with this name.
fn signals_of(client: &Connection, member: &'static str) -> zbus::MessageStream {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.tuna.CloudDrive1")
        .member(member)
        .build()
        .unwrap();
    let stream = zbus::MessageStream::for_match_rule(rule, client, None);
    zbus::block_on(stream).unwrap()
}

/// The roots of the `HeldFilesChanged` signals not read yet.
fn held_signals(stream: &mut zbus::MessageStream) -> Vec<String> {
    let mut seen = Vec::new();
    while let Some(message) = zbus::block_on(future::poll_once(stream.next())) {
        let message = message.unwrap().unwrap();
        seen.push(message.body().deserialize().unwrap());
    }
    seen
}

#[test]
fn held_files_are_listed_and_upload_once_accepted_over_the_bus() {
    let remote = MockRemote::with(&[("a.txt", "theirs"), ("same.txt", "same")]);
    let local = [("new.txt", "new"), ("a.txt", "mine"), ("same.txt", "same")];
    let session = Session::holding(remote, &local);
    let mut changed = held_stream(&session);
    // No later sync but the one that accepting asks for.
    let _syncing = session.start_syncing(ONCE);
    let held = [session.path("a.txt"), session.path("new.txt")];
    wait_until("the held files", || session.held() == held);
    // The first sync tells of them, once.
    give_it_time();
    assert_eq!(held_signals(&mut changed), [session.root.as_str()]);
    assert_eq!(session.remote.paths(), ["a.txt", "same.txt"]);

    session.accept(&held).unwrap();
    assert!(session.held().is_empty());
    // Told before the call is answered.
    assert_eq!(held_signals(&mut changed), [session.root.as_str()]);
    session.wait_for_upload("new.txt", "new");
    let copy = session.path(COPY);
    wait_until("the conflict copy", || Path::new(&copy).exists());
    let read = |name| std::fs::read_to_string(session.path(name)).unwrap();
    assert_eq!(read("a.txt"), "theirs");
    assert_eq!(read(COPY), "mine");
    // The next sync uploads the copy.
    session.set_paused(true);
    session.set_paused(false);
    session.wait_for_upload(COPY, "mine");
    assert_eq!(session.remote.read("a.txt").unwrap(), "theirs");
    // Neither the later syncs nor their events changed what is held.
    assert_eq!(held_signals(&mut changed), Vec::<String>::new());
}

#[test]
fn a_refused_acceptance_of_held_files_uploads_nothing_over_the_bus() {
    let remote = MockRemote::with(&[]);
    let session = Session::holding(remote, &[("a.txt", "one"), ("b.txt", "two")]);
    let held = [session.path("a.txt"), session.path("b.txt")];
    let refused = |result: Result<(), String>, name: &str| {
        let error = result.unwrap_err();
        let expected = format!("org.tuna.CloudDrive.Error.{name}:");
        assert!(error.starts_with(&expected), "{error}");
    };

    for root in [session.path("missing"), "/nowhere".to_owned()] {
        let listed = session.call::<_, Vec<String>>("ListHeld", &(&root,));
        refused(listed.map(drop), "InvalidPath");
        refused(
            session.call("AcceptLocalFiles", &(&root, &held[..])),
            "InvalidPath",
        );
    }

    // Not synced yet, so which files are held is not known.
    assert!(session.held().is_empty());
    refused(session.accept(&[]), "HeldChanged");
    refused(session.accept(&held), "HeldChanged");

    let _syncing = session.start_syncing(ONCE);
    wait_until("the held files", || session.held() == held);
    let extra = [held[0].clone(), held[1].clone(), session.path("c.txt")];
    let relative = ["a.txt".to_owned(), "b.txt".to_owned()];
    for paths in [&[][..], &held[..1], &extra, &relative] {
        refused(session.accept(paths), "HeldChanged");
    }
    assert_eq!(session.held(), held);
    // Also not by the sync that a resume starts.
    session.set_paused(true);
    session.set_paused(false);
    give_it_time();
    assert!(session.remote.paths().is_empty());

    // Accepted while paused, nothing is transferred until resumed. The order
    // of the list does not matter.
    session.set_paused(true);
    session.accept(&[held[1].clone(), held[0].clone()]).unwrap();
    give_it_time();
    assert!(session.remote.paths().is_empty());
    session.set_paused(false);
    session.wait_for_upload("a.txt", "one");
    session.wait_for_upload("b.txt", "two");
}

/// The StatusChanged signals not read yet. The service sends them before it
/// answers the call that caused them, so none is still to come.
fn status_signals(stream: &mut zbus::MessageStream) -> Vec<(String, u32)> {
    let mut seen = Vec::new();
    while let Some(message) = zbus::block_on(future::poll_once(stream.next())) {
        let message = message.unwrap().unwrap();
        seen.push(message.body().deserialize().unwrap());
    }
    seen
}

#[test]
fn the_overall_status_and_pause_are_served_over_the_bus() {
    let files = [("a.txt", "one"), ("b.txt", "two"), ("c.txt", "three")];
    let session = Session::start(&files);
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.tuna.CloudDrive1")
        .member("StatusChanged")
        .build()
        .unwrap();
    let stream = zbus::MessageStream::for_match_rule(rule, &session.client, None);
    let mut stream = zbus::block_on(stream).unwrap();
    let status = |state: &str, files: u32| (state.to_owned(), files);
    assert_eq!(session.status(), status("up-to-date", 0));

    // Repeating a value is no error and no change.
    session.set_paused(false);
    assert_eq!(status_signals(&mut stream), []);
    session.set_paused(true);
    session.set_paused(true);
    assert_eq!(session.status(), status("paused", 0));
    assert_eq!(status_signals(&mut stream), [status("paused", 0)]);

    // An explicit request works while paused. Both calls answer during its
    // transfer.
    let (send, answer) = mpsc::channel();
    let client = session.client.clone();
    session.remote.during_next_fetch(move || {
        let (done, wait) = mpsc::channel();
        std::thread::spawn(move || {
            let paused: (String, u32) = call(&client, "GetStatus", &()).unwrap();
            call::<_, ()>(&client, "SetPaused", &(false,)).unwrap();
            let resumed: (String, u32) = call(&client, "GetStatus", &()).unwrap();
            let _: Vec<String> = call(&client, "ListPinned", &()).unwrap();
            done.send((paused, resumed)).unwrap();
        });
        send.send(wait.recv_timeout(Duration::from_secs(5)))
            .unwrap();
    });
    session.pin("a.txt").unwrap();
    assert_eq!(
        answer.recv().unwrap().unwrap(),
        (status("paused", 1), status("syncing", 1))
    );
    assert_eq!(
        status_signals(&mut stream),
        [
            status("paused", 1),
            status("syncing", 1),
            status("up-to-date", 0)
        ]
    );

    // A failure is only a state: the engine's text is nowhere.
    session
        .remote
        .set_failure(Some("GET https://remote/?access_token=s3cret"));
    for _ in 0..2 {
        let error = session.pin("b.txt").unwrap_err();
        assert!(!error.contains("s3cret"), "{error}");
    }
    assert_eq!(session.status(), status("error", 0));
    assert_eq!(status_signals(&mut stream), [status("error", 0)]);
    session.remote.set_failure(None);
    session.pin("b.txt").unwrap();
    assert_eq!(
        status_signals(&mut stream),
        [status("syncing", 1), status("up-to-date", 0)]
    );

    // Being offline changes the state of no file.
    session.remote.set_offline(true);
    for _ in 0..2 {
        session.pin("c.txt").unwrap_err();
    }
    assert_eq!(session.status(), status("offline", 0));
    assert_eq!(status_signals(&mut stream), [status("offline", 0)]);
    session.remote.set_offline(false);
    // Any answer from the service ends it, also one without an address.
    let web_url = session.call::<_, String>("GetWebUrl", &(session.path("c.txt"),));
    assert!(web_url.unwrap_err().contains("NoWebUrl"));
    assert_eq!(session.status(), status("up-to-date", 0));
    assert_eq!(status_signals(&mut stream), [status("up-to-date", 0)]);
}

impl Session {
    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.path(name), content).unwrap();
    }

    fn wait_for_upload(&self, name: &str, content: &str) {
        wait_until(name, || self.remote.read(name).as_deref() == Some(content));
    }
}

#[test]
fn a_scheduled_sync_runs_without_a_call_over_the_bus() {
    let session = Session::start(&[]);
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.tuna.CloudDrive1")
        .member("ItemStateChanged")
        .build()
        .unwrap();
    let stream = zbus::MessageStream::for_match_rule(rule, &session.client, None);
    let mut stream = zbus::block_on(stream).unwrap();
    let mut wait_for_synced = |name: &str| {
        let expected = (session.path(name), "synced".to_owned());
        let signal = async {
            loop {
                let message = stream.next().await.unwrap().unwrap();
                if message.body().deserialize::<(String, String)>().unwrap() == expected {
                    return;
                }
            }
        };
        let timeout = async {
            blocking::unblock(|| std::thread::sleep(Duration::from_secs(20))).await;
            panic!("no synced signal for {name}");
        };
        zbus::block_on(future::or(signal, timeout));
    };

    let _syncing = session.start_syncing(FAST);
    session.write("a.txt", "one");
    wait_for_synced("a.txt");
    session.wait_for_upload("a.txt", "one");

    session.set_paused(true);
    session.write("b.txt", "two");
    give_it_time();
    assert_eq!(session.remote.read("b.txt"), None);
    assert_eq!(session.status().0, "paused");
    session.set_paused(false);
    wait_for_synced("b.txt");
    session.wait_for_upload("b.txt", "two");
    wait_until("up to date", || session.status().0 == "up-to-date");
}

#[test]
fn scheduled_syncs_follow_changes_on_both_sides() {
    let session = Session::start(&[("a.txt", "one"), ("b.txt", "one")]);
    session.pin("a.txt").unwrap();
    session.pin("b.txt").unwrap();
    let _syncing = session.start_syncing(FAST);
    // Two rounds, so not only the first sync.
    for content in ["two", "three"] {
        session.write("a.txt", content);
        session.write("new.txt", content);
        session.remote.write("b.txt", content);
        session.wait_for_upload("a.txt", content);
        session.wait_for_upload("new.txt", content);
        let file = session.path("b.txt");
        wait_until("the remote change", || {
            std::fs::read_to_string(&file).unwrap() == content
        });
    }
}

#[test]
fn a_service_syncs_nothing_by_itself_until_told_to_start() {
    let session = Session::start(&[]);
    session.write("a.txt", "one");
    session.set_paused(true);
    session.set_paused(false);
    give_it_time();
    assert!(session.remote.paths().is_empty());
}

#[test]
fn only_the_end_of_a_pause_starts_a_sync_at_once() {
    let session = Session::start(&[]);
    session.write("a.txt", "one");
    let _syncing = session.start_syncing(ONCE);
    // The first sync has looked for new files, so it finds no later one.
    session.wait_for_upload("a.txt", "one");

    session.write("b.txt", "two");
    session.set_paused(false);
    give_it_time();
    assert_eq!(session.remote.read("b.txt"), None, "it was not paused");
    session.set_paused(true);
    give_it_time();
    assert_eq!(session.remote.read("b.txt"), None, "it is paused");
    session.set_paused(false);
    session.wait_for_upload("b.txt", "two");
}

#[test]
fn a_resume_during_a_running_sync_leads_to_one_more() {
    let session = Session::start(&[]);
    session.write("a.txt", "one");
    let (client, later) = (session.client.clone(), session.path("later.txt"));
    // On the thread of the sync: the calls do not wait for its end.
    session.remote.during_next_upload(move || {
        std::fs::write(later, "two").unwrap();
        call::<_, ()>(&client, "SetPaused", &(true,)).unwrap();
        call::<_, ()>(&client, "SetPaused", &(false,)).unwrap();
    });
    let before = session.remote.listings();
    let _syncing = session.start_syncing(ONCE);
    session.wait_for_upload("later.txt", "two");
    give_it_time();
    assert_eq!(session.remote.listings() - before, 2);
}

#[test]
fn failed_syncs_come_ever_later_and_a_resume_retries_at_once() {
    let session = Session::start(&[]);
    session.write("a.txt", "one");
    session.remote.set_failure(Some("wrong password"));
    let before = session.remote.listings();
    let started = Instant::now();
    let shortest = Duration::from_millis(30);
    let _syncing = session.start_syncing(Schedule { shortest, ..ONCE });
    wait_until("the fourth sync", || {
        session.remote.listings() - before >= 4
    });
    assert!(started.elapsed() >= shortest * (2 + 4 + 8));

    session.remote.set_failure(None);
    session.set_paused(true);
    session.set_paused(false);
    session.wait_for_upload("a.txt", "one");
}

#[test]
fn dropping_the_handle_stops_syncing_and_releases_the_drives() {
    let mut session = Session::start(&[]);
    session.write("a.txt", "one");
    let (entered, uploading) = mpsc::channel();
    let (finish, finished) = mpsc::channel::<()>();
    session.remote.during_next_upload(move || {
        entered.send(()).unwrap();
        // An error is a failed test that has let go of the sender.
        let _ = finished.recv();
    });
    let syncing = session.start_syncing(FAST);
    uploading.recv_timeout(Duration::from_secs(20)).unwrap();

    // Does not wait for the running sync, which finishes.
    drop(syncing);
    session.write("b.txt", "two");
    session.set_paused(true);
    session.set_paused(false);
    finish.send(()).unwrap();
    session.wait_for_upload("a.txt", "one");
    give_it_time();
    session.stop();
    assert_eq!(session.remote.paths(), ["a.txt"]);

    // Also from a wait.
    let drive = session.open_drive();
    session.serve(drive);
    let syncing = session.start_syncing(ONCE);
    session.wait_for_upload("b.txt", "two");
    drop(syncing);
    session.stop();
}

#[test]
fn syncing_ends_when_the_connection_closes() {
    for paused in [false, true] {
        let mut session = Session::start(&[]);
        session.write("a.txt", "one");
        let _syncing = session.start_syncing(ONCE);
        session.wait_for_upload("a.txt", "one");
        session.set_paused(paused);
        let server = session.server.take().unwrap();
        zbus::block_on(server.close()).unwrap();
        session.wait_for_the_drive_to_go();
    }
}

#[test]
fn a_slow_drive_does_not_delay_another() {
    let mut session = Session::start(&[]);
    session.write("a.txt", "one");
    session.stop();
    let other = tempfile::tempdir().unwrap();
    let other_remote = MockRemote::with(&[]);
    let other_drive = Drive::new(other.path(), other_remote.clone()).unwrap();
    let (finish, finished) = mpsc::channel::<()>();
    session.remote.during_next_upload(move || {
        let _ = finished.recv();
    });
    let folders = vec![
        Folder::new("Slow", session.open_drive()),
        Folder::new("Other", other_drive),
    ];
    let builder = service::serve(connect(&session.bus.address), folders);
    session.server = Some(zbus::block_on(builder.build()).unwrap());

    let _syncing = session.start_syncing(FAST);
    std::fs::write(other.path().join("b.txt"), "two").unwrap();
    wait_until("the other drive", || other_remote.read("b.txt").is_some());
    assert_eq!(session.remote.read("a.txt"), None);
    finish.send(()).unwrap();
    session.wait_for_upload("a.txt", "one");
}

impl Session {
    /// The service follows the stand-ins on the session's own private bus.
    fn follow_conditions(&self) -> Following {
        let system = zbus::block_on(connect(&self.bus.address).build()).unwrap();
        let server = self.server.as_ref().unwrap();
        let following = zbus::block_on(service::follow_conditions(server, &system)).unwrap();
        *self.system.borrow_mut() = Some(system);
        following
    }

    fn reason(&self) -> String {
        self.call("GetPauseReason", &()).unwrap()
    }

    fn wait_for_reason(&self, reason: &str) {
        wait_until(&format!("the reason {reason:?}"), || {
            self.reason() == reason
        });
        assert_eq!(self.status().0 == "paused", !reason.is_empty());
    }

    fn signals(&self, member: &'static str) -> zbus::MessageStream {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.tuna.CloudDrive1")
            .member(member)
            .build()
            .unwrap();
        zbus::block_on(zbus::MessageStream::for_match_rule(
            rule,
            &self.client,
            None,
        ))
        .unwrap()
    }
}

/// The PauseReasonChanged signals up to the `count`th, and any more that have
/// come by then.
fn reason_signals(stream: &mut zbus::MessageStream, count: usize) -> Vec<String> {
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        while let Some(message) = zbus::block_on(future::poll_once(stream.next())) {
            seen.push(message.unwrap().unwrap().body().deserialize().unwrap());
        }
        if seen.len() >= count {
            return seen;
        }
        assert!(Instant::now() < deadline, "only the reasons {seen:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn syncing_pauses_by_itself_on_a_metered_connection_and_in_power_saver_mode_over_the_bus() {
    let session = Session::start(&[]);
    let network = NetworkManager::start(&session.bus.address, system::YES);
    let power = PowerProfiles::start(&session.bus.address, "balanced");
    let mut reasons = session.signals("PauseReasonChanged");
    let mut statuses = session.signals("StatusChanged");
    assert_eq!(session.reason(), "");

    // Metered from the start: not even the first sync runs.
    let _following = session.follow_conditions();
    assert_eq!(session.reason(), "metered");
    assert_eq!(session.status().0, "paused");
    // One sync at the start and one at each end of a pause, but none by time.
    let _syncing = session.start_syncing(ONCE);
    session.write("a.txt", "one");
    give_it_time();
    assert!(session.remote.paths().is_empty());
    assert_eq!(session.remote.listings(), 1, "only the refresh of the test");

    // The person overrides it, for this connection only.
    session.set_paused(false);
    session.wait_for_upload("a.txt", "one");
    assert_eq!(session.reason(), "");
    network.set(system::GUESS_YES);
    give_it_time();
    assert_eq!(session.reason(), "", "it never stopped being metered");
    // At once after each other: the end of the override is not missed.
    network.set(system::NO);
    network.set(system::YES);
    session.wait_for_reason("metered");
    session.write("b.txt", "two");
    give_it_time();
    assert_eq!(session.remote.read("b.txt"), None);

    // From one reason to the other, still paused.
    power.set("power-saver");
    give_it_time();
    assert_eq!(session.reason(), "metered");
    network.set(system::NO);
    session.wait_for_reason("power-saver");
    give_it_time();
    assert_eq!(session.remote.read("b.txt"), None);

    // Resumes without a call, with one sync.
    let listings = session.remote.listings();
    power.set("performance");
    session.wait_for_upload("b.txt", "two");
    session.wait_for_reason("");
    give_it_time();
    assert_eq!(session.remote.listings() - listings, 1);

    let expected = ["metered", "", "metered", "power-saver", ""];
    assert_eq!(reason_signals(&mut reasons, expected.len()), expected);
    let mut states: Vec<String> = status_signals(&mut statuses)
        .into_iter()
        .map(|(state, _)| state)
        .collect();
    // The number of files changes too.
    states.dedup();
    let pauses = states.iter().filter(|state| *state == "paused").count();
    assert_eq!(pauses, 2, "{states:?}");
}

#[test]
fn a_user_pause_outlasts_the_automatic_ones_over_the_bus() {
    let session = Session::start(&[]);
    let network = NetworkManager::start(&session.bus.address, system::YES);
    let mut reasons = session.signals("PauseReasonChanged");
    let following = session.follow_conditions();
    let _syncing = session.start_syncing(ONCE);
    assert_eq!(session.reason(), "metered");

    session.set_paused(true);
    assert_eq!(session.reason(), "user");
    // Ends the pause and overrides the metered connection in one click.
    session.set_paused(false);
    assert_eq!(session.reason(), "");
    session.set_paused(true);
    network.set(system::NO);
    give_it_time();
    assert_eq!(session.reason(), "user");
    session.set_paused(false);
    assert_eq!(session.reason(), "");
    let expected = ["metered", "user", "", "user", ""];
    assert_eq!(reason_signals(&mut reasons, expected.len()), expected);

    // An explicit request works during an automatic pause.
    network.set(system::YES);
    session.wait_for_reason("metered");
    session.write("d.txt", "four");
    session.pin("d.txt").unwrap();
    assert_eq!(session.remote.read("d.txt").as_deref(), Some("four"));

    // Without the handle nothing is followed.
    drop(following);
    session.wait_for_reason("");
    network.set(system::NO);
    network.set(system::YES);
    give_it_time();
    assert_eq!(session.reason(), "");
}

#[test]
fn a_second_follower_replaces_the_first() {
    let session = Session::start(&[]);
    let _network = NetworkManager::start(&session.bus.address, system::YES);
    let first = session.follow_conditions();
    let second = session.follow_conditions();
    drop(first);
    give_it_time();
    assert_eq!(session.reason(), "metered");
    drop(second);
    session.wait_for_reason("");
}

#[test]
fn services_that_are_absent_leave_or_answer_wrongly_do_not_pause() {
    let session = Session::start(&[]);
    let address = &session.bus.address;
    let _following = session.follow_conditions();
    assert_eq!(session.reason(), "");

    // They appear, and leave.
    let network = NetworkManager::start(address, system::GUESS_YES);
    session.wait_for_reason("metered");
    network.stop();
    session.wait_for_reason("");
    let power = OldPowerProfiles::start(address, "power-saver");
    session.wait_for_reason("power-saver");
    // The newer name counts first.
    let newer = PowerProfiles::start(address, "balanced");
    session.wait_for_reason("");
    newer.stop();
    session.wait_for_reason("power-saver");
    power.stop();
    session.wait_for_reason("");

    let odd = OddNetworkManager::start(address, "1");
    give_it_time();
    odd.set("3");
    give_it_time();
    assert_eq!(session.reason(), "");
    odd.stop();

    // The values that are not metered, and a signal of someone else.
    for value in [system::UNKNOWN, system::NO, system::GUESS_NO, 5] {
        let network = NetworkManager::start(address, value);
        give_it_time();
        assert_eq!(session.reason(), "", "{value}");
        network.stop();
    }
    let _network = NetworkManager::start(address, system::NO);
    let changed =
        std::collections::HashMap::from([("Metered", zbus::zvariant::Variant::from(1_u32))]);
    let follower = session
        .system
        .borrow()
        .as_ref()
        .unwrap()
        .unique_name()
        .unwrap()
        .to_string();
    let body = (NetworkManager::NAME, changed, Vec::<&str>::new());
    let forged = session.client.emit_signal(
        Some(follower.as_str()),
        NetworkManager::PATH,
        "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
        &body,
    );
    zbus::block_on(forged).unwrap();
    give_it_time();
    assert_eq!(session.reason(), "");
}

#[test]
fn a_service_that_does_not_answer_holds_up_the_start_only_shortly() {
    let session = Session::start(&[]);
    // Has the name, but nothing that answers.
    let silent = connect(&session.bus.address).name(NetworkManager::NAME);
    let silent = zbus::block_on(silent.build()).unwrap();
    let _power = PowerProfiles::start(&session.bus.address, "power-saver");
    let started = Instant::now();
    let _following = session.follow_conditions();
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(session.reason(), "power-saver");
    drop(silent);
}

#[test]
fn following_ends_when_a_connection_closes() {
    let mut session = Session::start(&[]);
    let _network = NetworkManager::start(&session.bus.address, system::YES);
    // The system bus goes away.
    let _following = session.follow_conditions();
    assert_eq!(session.reason(), "metered");
    zbus::block_on(session.system.take().unwrap().close()).unwrap();
    session.wait_for_reason("");

    let _following = session.follow_conditions();
    assert_eq!(session.reason(), "metered");
    let server = session.server.take().unwrap();
    zbus::block_on(server.close()).unwrap();
    session.wait_for_the_drive_to_go();
}

/// One of `ListFolders`: name and path.
type Listed = (String, String);

#[test]
fn a_nextcloud_account_gets_a_synced_folder_over_the_bus() {
    let bus = Bus::start();
    let server = DavServer::with(&[]);
    let enabled = Account::nextcloud("account_1", &server);
    let switched_off = Account {
        files: false,
        files_disabled: true,
        ..enabled.clone()
    };
    let dir = tempfile::tempdir().unwrap();
    let (home, state) = (dir.path().join("home"), dir.path().join("state"));
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&state).unwrap();
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();

    // One run of the service with the accounts there are then.
    let run = |account: &Account, during: &dyn Fn(&[Listed])| {
        let _goa = Goa::start(&bus.address, std::slice::from_ref(account));
        let opened = zbus::block_on(accounts::open(&client, &home, &state)).unwrap();
        assert_eq!(opened.skipped, []);
        let builder = service::serve(connect(&bus.address), opened.folders);
        let service = zbus::block_on(builder.build()).unwrap();
        let syncing = zbus::block_on(service::start_syncing(&service, FAST)).unwrap();
        let folders: Vec<Listed> = call(&client, "ListFolders", &()).unwrap();
        during(&folders);
        drop(syncing);
        zbus::block_on(service.graceful_shutdown());
    };

    let root = home.canonicalize().unwrap().join("Nextcloud");
    let listed = [("Nextcloud".to_owned(), root.to_str().unwrap().to_owned())];
    let file = root.join("a.txt");
    let uploaded = |content: &str| {
        wait_until(content, || server.read("a.txt").as_deref() == Some(content));
    };
    run(&enabled, &|folders| {
        assert_eq!(folders, listed);
        std::fs::write(&file, "one").unwrap();
        uploaded("one");
        let path = file.to_str().unwrap();
        wait_until("synced", || {
            call::<_, String>(&client, "GetState", &(path,)).unwrap() == "synced"
        });
    });

    std::fs::write(&file, "edited").unwrap();
    run(&switched_off, &|folders| {
        assert_eq!(folders, []);
        give_it_time();
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "edited");
    assert_eq!(server.read("a.txt").unwrap(), "one");

    run(&enabled, &|folders| {
        assert_eq!(folders, listed);
        uploaded("edited");
    });
    // No second folder and no conflict copy.
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    assert_eq!(server.paths(), ["a.txt"]);
}

#[test]
fn an_account_switched_off_and_on_is_followed_without_a_restart_over_the_bus() {
    let bus = Bus::start();
    let server = DavServer::with(&[]);
    let goa = Goa::start(&bus.address, &[Account::nextcloud("account_1", &server)]);
    goa.switch_files("account_1", false);
    let dir = tempfile::tempdir().unwrap();
    let (home, state) = (dir.path().join("home"), dir.path().join("state"));
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&state).unwrap();
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let builder = service::serve(connect(&bus.address), Vec::new());
    let service = zbus::block_on(builder.build()).unwrap();
    let _syncing = zbus::block_on(service::start_syncing(&service, FAST)).unwrap();
    let settle = Duration::from_millis(20);
    let following = accounts::follow(&service, &home, &state, settle);
    let _following = zbus::block_on(following).unwrap();
    let folders = || call::<_, Vec<Listed>>(&client, "ListFolders", &()).unwrap();
    assert_eq!(folders(), []);

    let root = home.canonicalize().unwrap().join("Nextcloud");
    let listed = [("Nextcloud".to_owned(), root.to_str().unwrap().to_owned())];
    let file = root.join("a.txt");
    let state = || call::<_, String>(&client, "GetState", &(file.to_str().unwrap(),));
    let uploaded = |content: &str| {
        wait_until(content, || server.read("a.txt").as_deref() == Some(content));
    };
    goa.switch_files("account_1", true);
    wait_until("the folder", || folders() == listed);
    std::fs::write(&file, "one").unwrap();
    uploaded("one");
    wait_until("synced", || state().unwrap() == "synced");

    goa.switch_files("account_1", false);
    wait_until("no folder", || folders().is_empty());
    let error = state().unwrap_err();
    assert!(error.starts_with("org.tuna.CloudDrive.Error.InvalidPath"));
    std::fs::write(&file, "edited").unwrap();
    give_it_time();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "edited");
    assert_eq!(server.read("a.txt").unwrap(), "one");

    goa.switch_files("account_1", true);
    uploaded("edited");
    assert_eq!(folders(), listed);
    // No second folder and no conflict copy.
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    assert_eq!(server.paths(), ["a.txt"]);
}

/// The `UnsyncedCounted` signals that came and were not read yet: (root, files).
fn counted(stream: &mut zbus::MessageStream) -> Vec<(String, i64)> {
    let mut all = Vec::new();
    while let Some(message) = zbus::block_on(future::poll_once(stream.next())) {
        let message = message.unwrap().unwrap();
        all.push(message.body().deserialize().unwrap());
    }
    all
}

#[test]
fn an_account_switched_off_or_removed_tells_what_was_left_unsynced_over_the_bus() {
    use std::os::unix::ffi::OsStrExt;

    let bus = Bus::start();
    let server = DavServer::with(&[]);
    let account = Account::nextcloud("account_1", &server);
    let goa = Goa::start(&bus.address, std::slice::from_ref(&account));
    let dir = tempfile::tempdir().unwrap();
    let (home, state) = (dir.path().join("home"), dir.path().join("state"));
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&state).unwrap();
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let mut signals = signals_of(&client, "UnsyncedCounted");
    let builder = service::serve(connect(&bus.address), Vec::new());
    let service = zbus::block_on(builder.build()).unwrap();
    let _syncing = zbus::block_on(service::start_syncing(&service, FAST)).unwrap();
    let following = accounts::follow(&service, &home, &state, Duration::from_millis(20));
    let _following = zbus::block_on(following).unwrap();

    let root = home.canonicalize().unwrap().join("Nextcloud");
    let text = root.to_str().unwrap().to_owned();
    let listed = [("Nextcloud".to_owned(), text.clone())];
    let folders = || call::<_, Vec<Listed>>(&client, "ListFolders", &()).unwrap();
    let opened = || wait_until("the folder", || folders() == listed);
    let closed = || wait_until("no folder", || folders().is_empty());
    let paused = |paused: bool| call::<_, ()>(&client, "SetPaused", &(paused,)).unwrap();
    let write = |name: &str, content: &str| std::fs::write(root.join(name), content).unwrap();
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
    let mut told = |files: i64| {
        let mut all = Vec::new();
        wait_until("the count", || {
            all.extend(counted(&mut signals));
            !all.is_empty()
        });
        assert_eq!(all, [(text.clone(), files)]);
    };

    // All synced.
    opened();
    write("a.txt", "one");
    let file = root.join("a.txt");
    wait_until("synced", || {
        call::<_, String>(&client, "GetState", &(file.to_str().unwrap(),)).unwrap() == "synced"
    });
    let mut pinned = signals_of(&client, "PinnedChanged");
    call::<_, ()>(&client, "Pin", &(file.to_str().unwrap(),)).unwrap();
    goa.switch_files("account_1", false);
    closed();
    told(0);
    // Nothing of a folder that is not listed is pinned.
    let file_text = file.to_str().unwrap().to_owned();
    assert_eq!(
        pinned_signals(&mut pinned),
        [(file_text.clone(), true), (file_text, false)]
    );
    assert!(call::<_, Vec<String>>(&client, "ListPinned", &())
        .unwrap()
        .is_empty());

    // A changed file and a new one.
    paused(true);
    goa.switch_files("account_1", true);
    opened();
    write("a.txt", "edited");
    write("b.txt", "new");
    goa.remove("account_1");
    closed();
    told(2);

    // Held files: without a store, what differs may be another account's.
    std::fs::remove_file(state.join("drive-account_1.json")).unwrap();
    let mut held = signals_of(&client, "HeldFilesChanged");
    paused(false);
    goa.add(&account);
    opened();
    wait_until("held", || !held_signals(&mut held).is_empty());
    goa.switch_files("account_1", false);
    closed();
    told(2);

    // A damaged store: what is on the remote is not known.
    std::fs::write(state.join("drive-account_1.json"), "{").unwrap();
    paused(true);
    goa.switch_files("account_1", true);
    opened();
    goa.switch_files("account_1", false);
    closed();
    told(-1);

    // A file that cannot be synced or counted.
    goa.switch_files("account_1", true);
    opened();
    let odd = root.join(std::ffi::OsStr::from_bytes(b"\xff"));
    std::fs::write(&odd, "odd").unwrap();
    goa.switch_files("account_1", false);
    closed();
    told(-1);

    // Other reasons to close a drive, and removing one that is closed.
    paused(false);
    goa.switch_files("account_1", true);
    opened();
    goa.change("account_1", |account| account.attention_needed = true);
    closed();
    goa.switch_files("account_1", false);
    give_it_time();
    goa.change("account_1", |account| account.attention_needed = false);
    goa.switch_files("account_1", true);
    opened();
    let elsewhere = DavServer::with(&[]);
    let uri = Account::nextcloud("account_1", &elsewhere).uri;
    goa.change("account_1", |account| account.uri = uri);
    wait_until("the new server", || !elsewhere.requests().is_empty());
    opened();
    drop(goa);
    give_it_time();
    assert_eq!(counted(&mut signals), []);

    assert_eq!(read("a.txt"), "edited");
    assert_eq!(read("b.txt"), "new");
    assert_eq!(std::fs::read(&odd).unwrap(), b"odd");
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 3);
    assert_eq!(server.read("a.txt").unwrap(), "one");
    assert_eq!(server.paths(), ["a.txt"]);
}

/// The home folder and `XDG_STATE_HOME` of a service process. Only the home
/// folder exists before the first start.
struct Person {
    home: PathBuf,
    state_home: PathBuf,
    _dir: tempfile::TempDir,
}

impl Person {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let (home, state_home) = (folder.join("home"), folder.join("state-home"));
        std::fs::create_dir(&home).unwrap();
        Self {
            home,
            state_home,
            _dir: dir,
        }
    }

    fn state(&self) -> PathBuf {
        self.state_home.join("tuna-clouddrive")
    }
}

/// The built service as a child process, which never outlives its test.
struct Process(Child);

impl Process {
    /// `system` is the address of its system bus.
    fn start(person: &Person, bus: &Bus, system: &str) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_tuna-clouddrive"))
            .env("HOME", &person.home)
            .env("XDG_STATE_HOME", &person.state_home)
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", system)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self(child)
    }

    /// Waits for it to end by itself. Returns also what it wrote to stderr.
    fn end(mut self) -> (ExitStatus, String) {
        let mut status = None;
        wait_until("the end of the process", || {
            status = self.0.try_wait().unwrap();
            status.is_some()
        });
        let mut errors = String::new();
        let mut stderr = self.0.stderr.take().unwrap();
        stderr.read_to_string(&mut errors).unwrap();
        (status.unwrap(), errors)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// An address at which there is no bus.
const NO_BUS: &str = "unix:path=/nonexistent/tuna-clouddrive-test";

/// Empty also while there is no service.
fn listed(client: &Connection) -> Vec<Listed> {
    call(client, "ListFolders", &()).unwrap_or_default()
}

fn wait_for_folder(client: &Connection, root: &Path) {
    let expected = [("Nextcloud".to_owned(), root.to_str().unwrap().to_owned())];
    wait_until("the folder", || listed(client) == expected);
}

fn entries(folder: &Path) -> usize {
    std::fs::read_dir(folder).unwrap().count()
}

#[test]
fn the_service_process_syncs_an_account_and_goes_on_after_a_restart_over_the_bus() {
    let bus = Bus::start();
    let server = DavServer::with(&[("cloud.txt", "from the cloud")]);
    let _goa = Goa::start(&bus.address, &[Account::nextcloud("account_1", &server)]);
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let person = Person::new();
    let root = person.home.join("Nextcloud");
    let state_is = |name: &str, state: &str| {
        let path = root.join(name);
        wait_until(&format!("{name} is {state}"), || {
            // Not found before the first sync has listed the server.
            call::<_, String>(&client, "GetState", &(path.to_str().unwrap(),)).as_deref()
                == Ok(state)
        });
    };

    let first = Process::start(&person, &bus, &bus.address);
    wait_for_folder(&client, &root);
    state_is("cloud.txt", "online-only");
    let cloud = root.join("cloud.txt");
    assert!(!cloud.exists());
    call::<_, ()>(&client, "Pin", &(cloud.to_str().unwrap(),)).unwrap();
    assert_eq!(std::fs::read_to_string(&cloud).unwrap(), "from the cloud");
    // It holds the names of accounts and files.
    for folder in [person.state_home.clone(), person.state()] {
        let mode = folder.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o700, "{folder:?}");
    }

    // The next timed sync is minutes away, so only a start can upload this.
    drop(first);
    wait_until("no service", || {
        call::<_, Vec<Listed>>(&client, "ListFolders", &()).is_err()
    });
    std::fs::write(root.join("local.txt"), "from this device").unwrap();
    assert_eq!(server.read("local.txt"), None);

    let _second = Process::start(&person, &bus, &bus.address);
    wait_for_folder(&client, &root);
    wait_until("the upload", || {
        server.read("local.txt").as_deref() == Some("from this device")
    });
    state_is("local.txt", "synced");
    state_is("cloud.txt", "synced");
    // No second folder and no conflict copy.
    assert_eq!(entries(&person.home), 1);
    assert_eq!(entries(&root), 2);
    assert_eq!(server.paths(), ["cloud.txt", "local.txt"]);
}

#[test]
fn a_second_service_process_fails_before_it_reads_an_account_or_makes_a_folder() {
    let bus = Bus::start();
    let server = DavServer::with(&[]);
    let goa = Goa::start(&bus.address, &[Account::nextcloud("account_1", &server)]);
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let (person, other) = (Person::new(), Person::new());
    let _first = Process::start(&person, &bus, NO_BUS);
    let root = person.home.join("Nextcloud");
    wait_for_folder(&client, &root);
    let asked = goa.asked();

    let (status, errors) = Process::start(&other, &bus, NO_BUS).end();
    assert_eq!(status.code(), Some(1), "{errors}");
    assert_eq!(
        errors,
        "tuna-clouddrive: cannot serve org.tuna.CloudDrive on the session bus\n"
    );
    assert_eq!(entries(&other.home), 0);
    assert!(!other.state_home.exists());
    assert_eq!(goa.asked(), asked);
    // The first one still serves.
    wait_for_folder(&client, &root);
}

#[test]
fn the_service_process_ends_successfully_with_the_session_bus() {
    let bus = Bus::start();
    let server = DavServer::with(&[]);
    let goa = Goa::start(&bus.address, &[Account::nextcloud("account_1", &server)]);
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let person = Person::new();
    // Its own system bus, which stays.
    let system = Bus::start();
    let process = Process::start(&person, &bus, &system.address);
    wait_for_folder(&client, &person.home.join("Nextcloud"));

    drop(bus);
    let (status, errors) = process.end();
    assert!(status.success(), "{status}: {errors}");
    assert_eq!(errors, "");
    drop(goa);
}

#[test]
fn the_service_process_ends_successfully_on_sigterm() {
    let bus = Bus::start();
    let server = DavServer::with(&[]);
    let _goa = Goa::start(&bus.address, &[Account::nextcloud("account_1", &server)]);
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let person = Person::new();
    let process = Process::start(&person, &bus, NO_BUS);
    wait_for_folder(&client, &person.home.join("Nextcloud"));

    let child = rustix::process::Pid::from_child(&process.0);
    rustix::process::kill_process(child, rustix::process::Signal::TERM).unwrap();
    let (status, errors) = process.end();
    assert!(status.success(), "{status}: {errors}");
    assert_eq!(errors, "");
}

#[test]
fn the_service_process_pauses_by_itself_if_there_is_a_system_bus() {
    let bus = Bus::start();
    let system = Bus::start();
    let server = DavServer::with(&[("cloud.txt", "from the cloud")]);
    let _goa = Goa::start(&bus.address, &[Account::nextcloud("account_1", &server)]);
    let _network = NetworkManager::start(&system.address, system::YES);
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let person = Person::new();
    let root = person.home.join("Nextcloud");
    let reason = || call::<_, String>(&client, "GetPauseReason", &()).unwrap();

    let metered = Process::start(&person, &bus, &system.address);
    wait_for_folder(&client, &root);
    assert_eq!(reason(), "metered");
    give_it_time();
    assert_eq!(
        server.requests(),
        Vec::<String>::new(),
        "not even the first sync"
    );
    drop(metered);
    wait_until("no service", || {
        call::<_, Vec<Listed>>(&client, "ListFolders", &()).is_err()
    });

    // Without a system bus it goes on, and syncs.
    let _process = Process::start(&person, &bus, NO_BUS);
    wait_for_folder(&client, &root);
    assert_eq!(reason(), "");
    wait_until("the first sync", || !server.requests().is_empty());
}

#[test]
fn the_adr_contract_names_every_member_and_error_of_the_interface() {
    let adr = include_str!("../../../docs/adr/0020-cloud-drive-service.md");
    let (_, contract) = adr.split_once("\n**Contract.**").unwrap();
    let (contract, _) = contract.split_once("\n**Data safety").unwrap();

    let session = Session::start(&[]);
    let reply = zbus::block_on(session.client.call_method(
        Some("org.tuna.CloudDrive"),
        "/org/tuna/CloudDrive",
        Some("org.freedesktop.DBus.Introspectable"),
        "Introspect",
        &(),
    ))
    .unwrap();
    let xml: String = reply.body().deserialize().unwrap();
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let document = roxmltree::Document::parse_with_options(&xml, options).unwrap();
    let interface = document
        .descendants()
        .find(|node| node.attribute("name") == Some("org.tuna.CloudDrive1"))
        .unwrap();
    for member in interface.children().filter(|node| node.is_element()) {
        let name = member.attribute("name").unwrap();
        let types = |direction: Option<&str>| -> String {
            member
                .children()
                .filter(|node| node.has_tag_name("arg"))
                .filter(|node| direction.is_none() || node.attribute("direction") == direction)
                .map(|node| node.attribute("type").unwrap())
                .collect()
        };
        let row = match member.tag_name().name() {
            "signal" => format!("| `{name}` (signal) | `{}` |", types(None)),
            _ => {
                let or_unit = |types: String| match types.as_str() {
                    "" => "()".to_owned(),
                    _ => types,
                };
                let (input, output) = (or_unit(types(Some("in"))), or_unit(types(Some("out"))));
                format!("| `{name}` | `{input} → {output}` |")
            }
        };
        assert!(contract.contains(&row), "the contract lacks the row {row}");
    }

    // Errors are not part of introspection, so they are read from the source.
    let source = include_str!("../src/service.rs");
    let (_, errors) = source.split_once("pub enum Error {").unwrap();
    let (errors, _) = errors.split_once('}').unwrap();
    let (_, listed) = contract.split_once("Errors are").unwrap();
    let (listed, _) = listed.split_once("`ListHeld`").unwrap();
    for name in errors
        .lines()
        .filter_map(|line| line.trim().strip_suffix("(String),"))
    {
        assert!(
            listed.contains(&format!("`{name}`")),
            "the contract lacks the error {name}"
        );
    }
}

type Recipients = Vec<(String, String, String)>;

/// A drive on a WebDAV test server with the file `docs/a.txt`, of id 4711.
fn sharing_session() -> (DavServer, Sharing) {
    let server = DavServer::with(&[("docs/a.txt", "current")]);
    server.set_file_id("4711");
    server.set_folder("hollow");
    server.set_shares("docs/a.txt", &[]);
    server.set_sharees(&[(0, "bob", "Bob", true), (1, "staff", "Staff", true)]);
    let session = Session::over(Arc::new(Https::new(server.account_engine())));
    (server, session)
}

fn only_reads(server: &DavServer) {
    server.each_request(|request| {
        assert!(
            matches!(&*request.method, "GET" | "PROPFIND"),
            "{}",
            request.method
        );
    });
}

#[track_caller]
fn refused_as<T: std::fmt::Debug>(result: Result<T, String>, name: &str) {
    let error = result.unwrap_err();
    let expected = format!("org.tuna.CloudDrive.Error.{name}: ");
    assert!(error.starts_with(&expected), "{error}");
    for secret in ["s3cret", "bob", "Bob", "for 7"] {
        assert!(!error.contains(secret), "{error}");
    }
}

#[test]
fn a_recipient_search_counts_only_what_is_searched_for_over_the_bus() {
    let (server, session) = sharing_session();
    let path = session.path("docs/a.txt");
    let find = |query: &str| session.call::<_, Recipients>("FindRecipients", &(&path, query));

    let before = server.requests().len();
    // A mark only changes another character, so it does not count.
    for query in ["e\u{301}", "\u{3000}\u{a0}", "b \u{200b}", "\u{1}b"] {
        refused_as(find(query), "Failed");
    }
    assert_eq!(server.requests().len(), before);

    // The search text cannot add to the address.
    find("a&lookup=true").unwrap();
    let asked = server.requests().pop().unwrap();
    assert!(asked.contains("?search=a%26lookup%3Dtrue&"), "{asked}");

    for folder in ["docs", "hollow"] {
        let asked = server.requests().len();
        let path = session.path(folder);
        refused_as(
            session.call::<_, Recipients>("FindRecipients", &(path, "bo")),
            "NotFound",
        );
        assert_eq!(server.requests().len(), asked);
    }
    refused_as(
        session.call::<_, Recipients>("FindRecipients", &("/etc/passwd", "bo")),
        "InvalidPath",
    );

    // An answer that is no search result, or a server without the search,
    // refuses a request for a new share too.
    let answers = [
        (ocs("200 OK", 200, ""), "Failed"),
        (dav_status("404 Not Found"), "NoSharing"),
    ];
    for (answer, error) in answers {
        server.answer(move |request| {
            let searched = request.target.starts_with(SHAREES);
            searched.then(|| answer.clone())
        });
        refused_as(find("bo"), error);
        let share = (&path, "person", "bob", "view");
        refused_as(session.call::<_, ()>("RequestShare", &share), error);
    }
    only_reads(&server);
}

#[test]
fn a_valid_share_request_ends_in_no_confirmation_over_the_bus() {
    // Without a checked compositor and prompter, as the installed service
    // checks them, nothing is asked. Sending is turned off so that the change
    // of a public link to edit, which the sending service refuses as
    // unsupported before it asks (`a_public_link_is_never_changed_to_edit_over_the_bus`),
    // reaches the same end as the other requests.
    let (server, mut session) = sharing_session();
    session.confirm_with(Confirmation {
        send_share_changes: false,
        ..Confirmation::default()
    });
    server.set_shares("docs/a.txt", &[(0, 1, "Bob"), (1, 1, "Staff"), (3, 1, "")]);
    let path = session.path("docs/a.txt");
    let share = |kind: &str, id: &str, access: &str| {
        session.call::<_, ()>("RequestShare", &(&path, kind, id, access))
    };
    refused_as(share("person", "bob", "view"), "NoConfirmation");
    refused_as(share("group", "staff", "edit"), "NoConfirmation");
    refused_as(share("public-link", "", "view"), "NoConfirmation");
    for id in ["7", "8", "9"] {
        let change = session.call::<_, ()>("RequestShareChange", &(&path, id, "edit"));
        refused_as(change, "NoConfirmation");
        let removal = session.call::<_, ()>("RequestShareRemoval", &(&path, id));
        refused_as(removal, "NoConfirmation");
    }

    // The account made it, or owns the file, and need not do both.
    for other in ["<uid_owner>", "<uid_file_owner>"] {
        server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
        server.edit_shares(
            "docs/a.txt",
            &format!("{other}alice-id"),
            &format!("{other}carol"),
        );
        let removal = session.call::<_, ()>("RequestShareRemoval", &(&path, "7"));
        refused_as(removal, "NoConfirmation");
    }

    // Only a person's id can be the account's own, and a link is told apart
    // from a share that is not a link.
    server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
    server.edit_shares("docs/a.txt", ">s3cret-id<", ">alice-id<");
    let removal = session.call::<_, ()>("RequestShareRemoval", &(&path, "7"));
    refused_as(removal, "NoConfirmation");
    server.set_shares("docs/a.txt", &[(3, 1, ""), (1, 1, "Staff")]);
    server.edit_shares("docs/a.txt", "for 8", "for 7");
    let removal = session.call::<_, ()>("RequestShareRemoval", &(&path, "7"));
    refused_as(removal, "NoConfirmation");

    // Links that differ in any one thing that the dialog shows of them.
    let second = "<id>8</id><share_type>3</share_type>\
                  <stime>784111777</stime><displayname_owner>Alice</displayname_owner>\
                  <label>for 8</label>";
    let same = second.replace("for 8", "for 7");
    for differs in [
        second.to_owned(),
        same.replace("784111777", "784111778"),
        same.replace(">Alice<", ">Carol<"),
        // The first of two elements counts.
        same.replace("<id>8</id>", "<id>8</id><uid_owner>carol</uid_owner>"),
    ] {
        server.set_shares("docs/a.txt", &[(3, 1, ""), (3, 1, "")]);
        server.edit_shares("docs/a.txt", second, &differs);
        for id in ["7", "8"] {
            let change = session.call::<_, ()>("RequestShareChange", &(&path, id, "edit"));
            refused_as(change, "NoConfirmation");
            let removal = session.call::<_, ()>("RequestShareRemoval", &(&path, id));
            refused_as(removal, "NoConfirmation");
        }
    }

    // A name of 1024 bytes is not too long.
    server.set_shares("docs/a.txt", &[(1, 1, &"x".repeat(1024))]);
    let removal = session.call::<_, ()>("RequestShareRemoval", &(&path, "7"));
    refused_as(removal, "NoConfirmation");

    // The engine does not take what a link has in place of a recipient.
    server.set_shares("docs/a.txt", &[(3, 1, ""), (1, 1, "Staff")]);
    let details = server.account_engine().share_details("docs/a.txt");
    let recipients: Vec<_> = details.unwrap().unwrap();
    let recipients: Vec<_> = recipients.iter().map(|s| s.recipient.as_deref()).collect();
    assert_eq!(recipients, [None, Some("s3cret-id")]);

    // A synced file is as good as one that is only online.
    session.pin("docs/a.txt").unwrap();
    refused_as(share("public-link", "", "edit"), "NoConfirmation");
    only_reads(&server);
}

#[test]
fn share_requests_that_break_a_rule_are_refused_over_the_bus() {
    let (server, session) = sharing_session();
    let path = session.path("docs/a.txt");
    let share = |path: &str, kind: &str, id: &str, access: &str| {
        session.call::<_, ()>("RequestShare", &(path, kind, id, access))
    };
    let change = |id: &str| session.call::<_, ()>("RequestShareChange", &(&path, id, "edit"));
    let remove = |id: &str| session.call::<_, ()>("RequestShareRemoval", &(&path, id));

    // Arguments, refused without asking the server.
    let before = server.requests().len();
    refused_as(share(&path, "other", "bob", "view"), "Failed");
    refused_as(share(&path, "person", "bob", "share"), "Failed");
    refused_as(share(&path, "person", "", "view"), "Failed");
    refused_as(share(&path, "public-link", "bob", "view"), "Failed");
    refused_as(
        share(&path, "person", "b\u{200b}ob", "view"),
        "UnsupportedShare",
    );
    refused_as(share(&path, "person", "b\nob", "view"), "UnsupportedShare");
    // A blank id would be an empty search, which the server answers with anyone.
    for id in [" ", "  ", "\u{3000}"] {
        refused_as(share(&path, "person", id, "view"), "UnsupportedShare");
        refused_as(share(&path, "group", id, "view"), "UnsupportedShare");
    }
    refused_as(
        session.call::<_, ()>("RequestShareChange", &(&path, "7", "none")),
        "Failed",
    );
    for id in ["", "7/..", "-7", "७", "123456789012345678901"] {
        refused_as(change(id), "NotFound");
        refused_as(remove(id), "NotFound");
    }
    refused_as(
        share("/etc/passwd", "public-link", "", "view"),
        "InvalidPath",
    );
    assert_eq!(server.requests().len(), before);

    for folder in ["docs", "hollow"] {
        let folder = session.path(folder);
        let asked = server.requests().len();
        refused_as(share(&folder, "public-link", "", "view"), "NotFound");
        refused_as(
            session.call::<_, ()>("RequestShareRemoval", &(&folder, "7")),
            "NotFound",
        );
        assert_eq!(server.requests().len(), asked);
    }

    // Recipients that the server does not list as asked.
    for (kind, id) in [("person", "carol"), ("group", "bob"), ("person", "bo")] {
        refused_as(share(&path, kind, id, "view"), "UnsupportedShare");
    }

    // A share that the server does not list, or lists for another file.
    server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
    refused_as(change("8"), "NotFound");
    server.edit_shares("docs/a.txt", "<file_source>4711", "<file_source>4712");
    refused_as(change("7"), "NotFound");
    refused_as(remove("7"), "NotFound");

    for kind in [4, 6, 10] {
        server.set_shares("docs/a.txt", &[(kind, 1, "Far")]);
        refused_as(change("7"), "UnsupportedShare");
        refused_as(remove("7"), "UnsupportedShare");
    }

    // Neither made by the account nor of a file it owns.
    server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
    server.edit_shares("docs/a.txt", ">alice-id<", ">carol<");
    refused_as(change("7"), "UnsupportedShare");
    refused_as(remove("7"), "UnsupportedShare");

    // `can_edit` is for a change and `can_delete` for a removal.
    for to in ["<can_edit/>", "<can_edit>0</can_edit>", ""] {
        server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
        server.edit_shares("docs/a.txt", "<can_edit>1</can_edit>", to);
        refused_as(change("7"), "UnsupportedShare");
        refused_as(remove("7"), "NoConfirmation");
    }
    for to in ["<can_delete/>", "<can_delete>0</can_delete>", ""] {
        server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
        server.edit_shares("docs/a.txt", "<can_delete>1</can_delete>", to);
        refused_as(remove("7"), "UnsupportedShare");
        refused_as(change("7"), "NoConfirmation");
    }

    // The account's own user id as the recipient, or none.
    for to in ["<share_with>alice-id</share_with>", ""] {
        server.set_shares("docs/a.txt", &[(0, 1, "Alice")]);
        server.edit_shares("docs/a.txt", "<share_with>s3cret-id</share_with>", to);
        refused_as(change("7"), "UnsupportedShare");
        refused_as(remove("7"), "UnsupportedShare");
    }

    // A share that the server does not say is of this file.
    server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
    server.edit_shares("docs/a.txt", "<file_source>4711</file_source>", "");
    refused_as(change("7"), "UnsupportedShare");
    refused_as(remove("7"), "UnsupportedShare");

    // A creator or recipient whose id cannot be shown as it is. The file is
    // the account's, so the rule of ownership passes.
    let long = "x".repeat(1025);
    for id in ["", "al\u{200b}ice", "al&#10;ice", "al\u{2028}ice", &long] {
        for (kind, from) in [
            (1, "<uid_owner>alice-id<"),
            (0, "<share_with>s3cret-id<"),
            (1, "<share_with>s3cret-id<"),
        ] {
            server.set_shares("docs/a.txt", &[(kind, 1, "Staff")]);
            let to = from.replace("alice-id", id).replace("s3cret-id", id);
            server.edit_shares("docs/a.txt", from, &to);
            refused_as(change("7"), "UnsupportedShare");
            refused_as(remove("7"), "UnsupportedShare");
        }
    }

    // An unusable id or name of any share refuses every request, also one
    // that does not concern that share.
    let unusable = |from: &str, to: &str| {
        server.set_shares("docs/a.txt", &[(1, 1, "Staff"), (1, 1, "Other")]);
        server.edit_shares("docs/a.txt", from, to);
        refused_as(share(&path, "public-link", "", "view"), "Failed");
        refused_as(share(&path, "person", "bob", "view"), "Failed");
        refused_as(change("7"), "Failed");
        refused_as(remove("7"), "Failed");
    };
    for text in ["a&#10;b", "a\u{2028}b", "a\u{2029}b", &long] {
        unusable(">Other<", &format!(">{text}<"));
        unusable(">for 8<", &format!(">{text}<"));
        unusable(
            "<displayname_owner>Alice</displayname_owner><label>for 8",
            &format!("<displayname_owner>{text}</displayname_owner><label>for 8"),
        );
    }
    for id in ["8/..", "-8", "123456789012345678901"] {
        unusable("<id>8<", &format!("<id>{id}<"));
    }
    // Two shares with one id cannot be told apart.
    unusable("<id>8<", "<id>7<");

    // The same for what the sharee search gives.
    server.set_shares("docs/a.txt", &[]);
    for (id, name) in [
        ("bobby", "B&#10;b"),
        ("bobby", "B\u{2028}b"),
        ("bobby", &*long),
        ("b&#10;bob", "Bob"),
    ] {
        server.set_sharees(&[(0, "bob", "Bob", true), (0, id, name, false)]);
        refused_as(share(&path, "person", "bob", "view"), "Failed");
    }

    // A server without the sharing app.
    server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
    server.answer(|request| {
        (request.target.starts_with(SHARES)).then(|| dav_status("404 Not Found"))
    });
    refused_as(share(&path, "public-link", "", "view"), "NoSharing");
    refused_as(change("7"), "NoSharing");
    server.answer_normally();

    // Links that the dialog could not tell apart.
    for (first, second) in [
        ("same", "same"),
        ("x\u{200b}", "x\u{200c}"),
        ("same", " same "),
        ("", "  "),
    ] {
        server.set_shares("docs/a.txt", &[(3, 1, ""), (3, 1, "")]);
        server.edit_shares("docs/a.txt", "for 7", first);
        server.edit_shares("docs/a.txt", "for 8", second);
        refused_as(change("7"), "UnsupportedShare");
        refused_as(remove("8"), "UnsupportedShare");
    }

    // The user id cannot be learned.
    server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
    server.answer(|request| {
        (request.method == "PROPFIND" && request.target == DAV_ROOT)
            .then(|| dav_status("403 Forbidden"))
    });
    refused_as(change("7"), "UnsupportedShare");
    refused_as(remove("7"), "UnsupportedShare");
    server.answer_normally();

    // Content that is not the server's.
    session.pin("docs/a.txt").unwrap();
    std::fs::write(&path, "mine").unwrap();
    refused_as(share(&path, "public-link", "", "view"), "UnsyncedChanges");
    refused_as(change("7"), "UnsyncedChanges");
    refused_as(remove("7"), "UnsyncedChanges");

    // The server has a folder where the drive knows a file.
    std::fs::write(&path, "current").unwrap();
    server.set_folder("docs/a.txt");
    refused_as(share(&path, "public-link", "", "view"), "NotFound");
    refused_as(change("7"), "NotFound");
    only_reads(&server);
}

/// The time that the pauses go by, moved only by hand.
#[derive(Clone)]
struct Clock {
    now: Arc<Mutex<Instant>>,
    reads: Arc<AtomicUsize>,
}

impl Clock {
    fn new() -> Self {
        Self {
            now: Arc::new(Mutex::new(Instant::now())),
            reads: Arc::default(),
        }
    }

    /// How often the service has asked for the time: when a request begins
    /// and when a dialog has closed.
    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn advance(&self, by: Duration) {
        *self.now.lock().unwrap() += by;
    }

    /// Checks that take the stand-ins for genuine, but for one `refused`.
    fn confirmation(&self, refused: Option<Role>, answer_time: Duration) -> Confirmation {
        let clock = self.clone();
        Confirmation {
            genuine: Arc::new(move |role, _| Some(role) != refused),
            now: Arc::new(move || {
                clock.reads.fetch_add(1, Ordering::SeqCst);
                *clock.now.lock().unwrap()
            }),
            answer_time,
            send_share_changes: false,
        }
    }
}

/// The wait after every dialog, and the pause after three without a yes.
const QUIET: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_secs(10 * 60);

type Sharing = Session<Https>;

impl Sharing {
    /// Serves the drive again, with these checks.
    fn confirm_with(&mut self, confirmation: Confirmation) {
        self.stop();
        let drive = self.open_drive();
        drive.refresh(&|_| {}).unwrap();
        let folder = Folder::new("Mock Drive", drive);
        let builder = connect(&self.bus.address);
        let builder = service::serve_with_confirmation(builder, vec![folder], confirmation);
        self.server = Some(zbus::block_on(builder.build()).unwrap());
    }

    fn ask(&self) -> Result<(), String> {
        let body = (self.path("docs/a.txt"), "person", "bob", "view");
        self.call("RequestShare", &body)
    }

    /// Asks from a connection of its own, without waiting for the answer.
    fn ask_from_another(&self) -> Connection {
        let other = zbus::block_on(connect(&self.bus.address).build()).unwrap();
        let body = (self.path("docs/a.txt"), "person", "bob", "view");
        send_request(&other, &body);
        other
    }
}

/// Closes a connection, and waits until the bus has told of it.
fn leave(client: Connection, bus: &Connection) {
    let name = client.unique_name().unwrap().to_string();
    zbus::block_on(client.close()).unwrap();
    let bus = zbus::block_on(zbus::fdo::DBusProxy::new(bus)).unwrap();
    wait_until("the caller to be gone", || {
        let name = name.as_str().try_into().unwrap();
        !zbus::block_on(bus.name_has_owner(name)).unwrap()
    });
}

fn send_request(client: &Connection, body: &(String, &str, &str, &str)) {
    let call = zbus::Message::method_call("/org/tuna/CloudDrive", "RequestShare")
        .destination("org.tuna.CloudDrive")
        .interface("org.tuna.CloudDrive1")
        .build(body)
        .unwrap();
    zbus::block_on(client.send(&call)).unwrap();
}

const NO_TIMEOUT: Duration = Duration::from_secs(60);

/// A drive as [`sharing_session`]'s, with a compositor and a prompter.
fn asking_session(refused: Option<Role>) -> (DavServer, Sharing, Shell, Clock) {
    let (server, mut session) = sharing_session();
    let clock = Clock::new();
    // Longer than any wait here, so that no timeout passes for another end.
    session.confirm_with(clock.confirmation(refused, NO_TIMEOUT));
    let shell = Shell::start(&session.bus.address);
    (server, session, shell, clock)
}

/// As [`asking_session`]'s with genuine stand-ins, with sending on or off.
fn asking(send: bool) -> (DavServer, Sharing, Shell, Clock) {
    let (server, mut session) = sharing_session();
    let clock = Clock::new();
    let mut confirmation = clock.confirmation(None, NO_TIMEOUT);
    confirmation.send_share_changes = send;
    session.confirm_with(confirmation);
    let shell = Shell::start(&session.bus.address);
    (server, session, shell, clock)
}

/// The keys and values of a dialog, with the type of what is not a string.
fn dialog(values: &Values) -> Vec<(String, String)> {
    use zbus::Variant as Value;
    let mut all: Vec<_> = values
        .iter()
        .map(|(key, value)| {
            let text = match &**value {
                Value::Str(text) => text.to_string(),
                Value::Bool(value) => format!("b {value}"),
                Value::I64(value) => format!("x {value}"),
                other => panic!("{key}: {other:?}"),
            };
            (key.clone(), text)
        })
        .collect();
    all.sort();
    all
}

fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut all: Vec<_> = pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    all.sort();
    all
}

#[test]
fn a_checked_prompter_is_shown_what_the_server_says_and_nothing_is_sent_over_the_bus() {
    let (server, session, shell, clock) = asking_session(None);
    server.set_sharees(&[(0, "bob", "B\u{200b}ob", true), (1, "staff", "Staff", true)]);
    let path = session.path("docs/a.txt");
    let address = server.account_url();
    let host = address.split('/').nth(2).unwrap();
    let common = [
        ("file-name", "a.txt"),
        ("path", "docs/a.txt"),
        ("drive", "Mock Drive"),
        ("host", host),
    ];
    let shown = |request: &dyn Fn() -> Result<(), String>, rest: &[(&str, &str)]| {
        clock.advance(QUIET);
        shell.answer(Answer::Yes);
        // Also a yes changes nothing yet.
        refused_as(request(), "NoConfirmation");
        let confirms = shell.confirms();
        let last = dialog(confirms.last().expect("a dialog"));
        assert_eq!(last, pairs(&[&common[..], rest].concat()));
    };
    let share = |kind: &'static str, id: &'static str| {
        let path = &path;
        let session = &session;
        move || session.call::<_, ()>("RequestShare", &(path, kind, id, "view"))
    };
    shown(
        &share("person", "bob"),
        &[
            ("operation", "share"),
            ("recipient-kind", "person"),
            ("recipient-name", "B\u{fffd}ob"),
            ("recipient-id", "bob"),
            ("new-access", "view"),
        ],
    );
    shown(
        &share("group", "staff"),
        &[
            ("operation", "share"),
            ("recipient-kind", "group"),
            ("recipient-name", "Staff"),
            ("recipient-id", "staff"),
            ("new-access", "view"),
        ],
    );
    shown(
        &share("public-link", ""),
        &[
            ("operation", "share"),
            ("recipient-kind", "public-link"),
            ("new-access", "view"),
        ],
    );

    let existing = [
        ("creator-name", "Alice"),
        ("creator-id", "alice-id"),
        ("access", "view"),
    ];
    // Read and the right to share on.
    server.set_shares("docs/a.txt", &[(0, 17, "Bob")]);
    let change = || session.call::<_, ()>("RequestShareChange", &(&path, "7", "edit"));
    let rest = [
        ("operation", "change"),
        ("recipient-kind", "person"),
        ("recipient-name", "Bob"),
        ("recipient-id", "s3cret-id"),
        ("new-access", "edit"),
        ("can-share-on", "b true"),
    ];
    shown(&change, &[&existing[..], &rest].concat());

    let removal = || session.call::<_, ()>("RequestShareRemoval", &(&path, "7"));
    server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
    let rest = [
        ("operation", "remove"),
        ("recipient-kind", "group"),
        ("recipient-name", "Staff"),
        ("recipient-id", "s3cret-id"),
        ("can-share-on", "b false"),
    ];
    shown(&removal, &[&existing[..], &rest].concat());

    server.set_shares("docs/a.txt", &[(3, 1, "")]);
    server.edit_shares("docs/a.txt", "for 7", "a\u{202e}b");
    let rest = [
        ("operation", "remove"),
        ("recipient-kind", "public-link"),
        ("link-label", "a\u{fffd}b"),
        ("created", "x 784111777"),
    ];
    shown(&removal, &[&existing[..], &rest].concat());
    assert_eq!(shell.cancels(), 0);
    only_reads(&server);
}

#[test]
fn only_a_checked_and_declared_prompter_is_asked_over_the_bus() {
    // What fails the check, and how often the compositor is asked for names.
    for (refused, listings) in [(Some(Role::Compositor), 0), (Some(Role::Prompter), 1)] {
        let (server, session, shell, _) = asking_session(refused);
        refused_as(session.ask(), "NoConfirmation");
        assert_eq!(
            (shell.listings(), shell.shown()),
            (listings, 0),
            "{refused:?}"
        );
        only_reads(&server);
    }

    let (server, session, shell, clock) = asking_session(None);
    shell.declare(false);
    refused_as(session.ask(), "NoConfirmation");
    assert_eq!(shell.shown(), 0);
    // No dialog, so no wait.
    shell.declare(true);
    refused_as(session.ask(), "Declined");
    assert_eq!(shell.shown(), 1);
    clock.advance(QUIET);
    shell.stop_compositor();
    refused_as(session.ask(), "NoConfirmation");
    only_reads(&server);

    // The checks of the service that is installed: the stand-ins are neither
    // the compositor nor the shell.
    let (server, session) = sharing_session();
    let shell = Shell::start(&session.bus.address);
    refused_as(session.ask(), "NoConfirmation");
    assert_eq!((shell.listings(), shell.shown()), (0, 0));
    only_reads(&server);
}

#[test]
fn every_way_a_dialog_closes_is_followed_by_busy_over_the_bus() {
    let (server, mut session, shell, clock) = asking_session(None);
    let just_closed = |session: &Sharing, shell: &Shell| {
        let shown = shell.shown();
        refused_as(session.ask(), "Busy");
        clock.advance(QUIET - Duration::from_millis(1));
        refused_as(session.ask(), "Busy");
        assert_eq!(shell.shown(), shown);
        clock.advance(Duration::from_millis(1));
    };
    // A yes, so that the dialogs before are not three without one.
    let confirmed = |session: &Sharing, shell: &Shell| {
        shell.answer(Answer::Yes);
        refused_as(session.ask(), "NoConfirmation");
        clock.advance(QUIET);
    };
    for (answer, error) in [
        (Answer::No, "Declined"),
        (Answer::Yes, "NoConfirmation"),
        (Answer::Fail, "NoConfirmation"),
        (Answer::Text, "NoConfirmation"),
        // From another connection, which changes nothing.
        (Answer::Forged, "Declined"),
    ] {
        shell.answer(answer);
        refused_as(session.ask(), error);
        just_closed(&session, &shell);
        confirmed(&session, &shell);
    }

    // The caller leaves the bus.
    shell.answer(Answer::Never);
    let shown = shell.shown();
    let other = session.ask_from_another();
    wait_until("the dialog", || shell.shown() > shown);
    refused_as(session.ask(), "Busy");
    let reads = clock.reads();
    zbus::block_on(other.close()).unwrap();
    // The dialog's end is recorded, so the wait after it has begun.
    wait_until("the dialog to close", || clock.reads() > reads);
    assert_eq!(shell.cancels(), 1);
    just_closed(&session, &shell);
    confirmed(&session, &shell);

    // No answer in time.
    session.confirm_with(clock.confirmation(None, Duration::from_millis(300)));
    shell.answer(Answer::Never);
    refused_as(session.ask(), "Declined");
    assert_eq!(shell.cancels(), 2);
    just_closed(&session, &shell);
    confirmed(&session, &shell);

    // The prompter says that it cannot: no dialog, so no wait.
    shell.answer(Answer::Busy);
    refused_as(session.ask(), "Busy");
    confirmed(&session, &shell);

    // The prompter leaves the bus.
    shell.answer(Answer::Leave);
    refused_as(session.ask(), "NoConfirmation");
    refused_as(session.ask(), "Busy");
    clock.advance(QUIET);
    refused_as(session.ask(), "NoConfirmation");
    only_reads(&server);
}

#[test]
fn a_caller_that_leaves_before_the_dialog_gets_none_over_the_bus() {
    // The clock stands still, so the next request may ask only if the one
    // before showed no dialog, and then its dialog is the only one.
    let next_is_the_first_dialog = |session: &Sharing, shell: &Shell| {
        wait_until("the request to end", || session.ask() != Err(busy()));
        assert_eq!(shell.shown(), 1);
    };
    let (server, session, shell, _) = asking_session(None);

    // While the server is asked, before the service watches the caller.
    let (arrived, arrival) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let mut held = false;
    server.answer(move |request| {
        if request.target.starts_with(SHARES) && !std::mem::replace(&mut held, true) {
            arrived.send(()).unwrap();
            released.recv().unwrap();
        }
        None
    });
    let other = session.ask_from_another();
    arrival.recv_timeout(Duration::from_secs(20)).unwrap();
    leave(other, &session.client);
    release.send(()).unwrap();
    next_is_the_first_dialog(&session, &shell);
    only_reads(&server);

    // While the compositor is asked.
    let (server, session, shell, _) = asking_session(None);
    shell.hold_listing();
    let other = session.ask_from_another();
    wait_until("the question", || shell.listings() == 1);
    leave(other, &session.client);
    shell.release();
    next_is_the_first_dialog(&session, &shell);
    only_reads(&server);
}

/// The whole error that a request gets while it may not ask.
fn busy() -> String {
    let text = "another share change is being confirmed, or one was asked just now";
    format!("org.tuna.CloudDrive.Error.Busy: {text}")
}

#[test]
fn three_dialogs_without_a_yes_pause_share_changes_for_ten_minutes_over_the_bus() {
    let (server, session, shell, clock) = asking_session(None);
    let no = || {
        refused_as(session.ask(), "Declined");
        clock.advance(QUIET);
    };
    let paused = || {
        let shown = shell.shown();
        clock.advance(PAUSE - QUIET - Duration::from_millis(1));
        refused_as(session.ask(), "Busy");
        assert_eq!(shell.shown(), shown);
        clock.advance(Duration::from_millis(1));
    };
    no();
    no();
    no();
    refused_as(session.ask(), "Busy");
    paused();
    // The count starts again, and a yes ends it.
    no();
    no();
    shell.answer(Answer::Yes);
    refused_as(session.ask(), "NoConfirmation");
    clock.advance(QUIET);
    no();
    no();
    no();
    paused();
    no();
    only_reads(&server);
}

#[test]
fn closing_the_drive_closes_the_dialog_over_the_bus() {
    let bus = Bus::start();
    let server = DavServer::with(&[("docs/a.txt", "current")]);
    server.set_file_id("4711");
    server.set_shares("docs/a.txt", &[]);
    server.set_sharees(&[(0, "bob", "Bob", true)]);
    let goa = Goa::start(&bus.address, &[Account::nextcloud("account_1", &server)]);
    let dir = tempfile::tempdir().unwrap();
    let (home, state) = (dir.path().join("home"), dir.path().join("state"));
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&state).unwrap();
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let clock = Clock::new();
    let confirmation = clock.confirmation(None, NO_TIMEOUT);
    let builder = connect(&bus.address);
    let builder = service::serve_with_confirmation(builder, Vec::new(), confirmation);
    let service = zbus::block_on(builder.build()).unwrap();
    let _syncing = zbus::block_on(service::start_syncing(&service, FAST)).unwrap();
    let following = accounts::follow(&service, &home, &state, Duration::from_millis(20));
    let _following = zbus::block_on(following).unwrap();
    let shell = Shell::start(&bus.address);

    let file = home.canonicalize().unwrap().join("Nextcloud/docs/a.txt");
    let file = file.to_str().unwrap().to_owned();
    let served = || call::<_, String>(&client, "GetState", &(&file,)).is_ok();
    let body = (file.clone(), "person", "bob", "view");
    let ask = || call::<_, ()>(&client, "RequestShare", &body);
    wait_until("the file", served);

    // Before the dialog, while the compositor does not answer.
    shell.hold_listing();
    std::thread::scope(|scope| {
        let asked = scope.spawn(ask);
        wait_until("the question", || shell.listings() == 1);
        goa.switch_files("account_1", false);
        refused_as(asked.join().unwrap(), "Declined");
    });
    assert_eq!(shell.shown(), 0);

    goa.switch_files("account_1", true);
    wait_until("the file again", served);
    shell.answer(Answer::Never);
    send_request(&client, &body);
    wait_until("the dialog", || shell.shown() == 1);
    let reads = clock.reads();
    goa.switch_files("account_1", false);
    wait_until("the dialog to close", || clock.reads() > reads);
    assert_eq!(shell.cancels(), 1);
    clock.advance(QUIET - Duration::from_millis(1));
    refused_as(ask(), "Busy");
    clock.advance(Duration::from_millis(1));
    refused_as(ask(), "InvalidPath");
    only_reads(&server);
}

/// Asks, has the server change while the dialog is open, then says yes.
fn yes_after(
    session: &Sharing,
    shell: &Shell,
    member: &str,
    body: &(impl zbus::export::serde::Serialize + zbus::zvariant::DynamicType + Sync),
    change: impl FnOnce(),
) -> Result<(), String> {
    let shown = shell.shown();
    shell.answer(Answer::Later);
    let client = &session.client;
    std::thread::scope(|scope| {
        let asked = scope.spawn(move || call::<_, ()>(client, member, body));
        wait_until("the dialog", || shell.shown() > shown);
        change();
        shell.say_yes();
        asked.join().unwrap()
    })
}

/// The requests for all the account's shares.
fn account_lists(server: &DavServer) -> usize {
    let all = format!("GET {SHARES}");
    let requests = server.requests();
    requests.iter().filter(|request| **request == all).count()
}

/// A server with one share of each kind, a person and a group to share with.
fn as_before(server: &DavServer) {
    server.answer_normally();
    server.write("docs/a.txt", "current");
    server.set_file_id("4711");
    server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
    server.set_sharees(&[(0, "bob", "Bob", true), (1, "staff", "Staff", true)]);
}

#[test]
fn after_a_yes_what_changed_on_the_server_is_changed_over_the_bus() {
    // Nor is anything sent once changes are sent.
    for send in [false, true] {
        what_stops_a_yes(send);
    }

    fn what_stops_a_yes(send: bool) {
        let (server, session, shell, clock) = asking(send);
        let path = session.path("docs/a.txt");
        let person = (&path, "person", "bob", "view");
        let group = (&path, "group", "staff", "view");
        let link = (&path, "public-link", "", "view");
        let change = (&path, "7", "edit");
        let removal = (&path, "7");
        let changed = |asked: Result<(), String>| {
            refused_as(asked, "Changed");
            clock.advance(QUIET);
        };

        // Another file at the path, or a folder.
        let other_file = || {
            server.set_file_id("4712");
            server.set_shares("docs/a.txt", &[(1, 1, "Staff")]);
        };
        let folder = || server.set_folder("docs/a.txt");
        for replace in [&other_file as &dyn Fn(), &folder] {
            for body in [&person, &group, &link] {
                as_before(&server);
                changed(yes_after(&session, &shell, "RequestShare", body, replace));
            }
            as_before(&server);
            let asked = yes_after(&session, &shell, "RequestShareChange", &change, replace);
            changed(asked);
            as_before(&server);
            let asked = yes_after(&session, &shell, "RequestShareRemoval", &removal, replace);
            changed(asked);
        }

        // Anything that the dialog showed of the share, and a share that the
        // rules no longer take or that is gone.
        let edit = |from: &'static str, to: &'static str| {
            let server = &server;
            move || server.edit_shares("docs/a.txt", from, to)
        };
        for (from, to) in [
            ("<permissions>1<", "<permissions>3<"),
            ("<permissions>1<", "<permissions>17<"),
            (">Alice<", ">Carol<"),
            ("<uid_owner>alice-id<", "<uid_owner>carol<"),
            (">s3cret-id<", ">other<"),
            (">Staff<", ">Others<"),
            ("<share_type>1<", "<share_type>0<"),
            ("<id>7<", "<id>9<"),
        ] {
            as_before(&server);
            let body = &change;
            changed(yes_after(
                &session,
                &shell,
                "RequestShareChange",
                body,
                edit(from, to),
            ));
            as_before(&server);
            let body = &removal;
            changed(yes_after(
                &session,
                &shell,
                "RequestShareRemoval",
                body,
                edit(from, to),
            ));
        }
        let gone = || server.set_shares("docs/a.txt", &[]);
        as_before(&server);
        changed(yes_after(
            &session,
            &shell,
            "RequestShareRemoval",
            &removal,
            gone,
        ));

        // The recipient has another name, or is gone.
        for found in [&[(0, "bob", "Robert", true)][..], &[]] {
            as_before(&server);
            let search = || server.set_sharees(found);
            changed(yes_after(&session, &shell, "RequestShare", &person, search));
        }
        assert_eq!(account_lists(&server), 0);
        only_reads(&server);
    }
}

#[test]
fn after_a_yes_what_cannot_be_read_is_offline_or_failed_over_the_bus() {
    // Nor is anything sent once changes are sent.
    for send in [false, true] {
        what_stops_a_yes(send);
    }

    fn what_stops_a_yes(send: bool) {
        let (server, session, shell, clock) = asking(send);
        let path = session.path("docs/a.txt");
        let person = (&path, "person", "bob", "view");
        let removal = (&path, "7");
        let refused = |member: &str, at: &'static str, answer: Vec<u8>, error: &str| {
            as_before(&server);
            let answers = || {
                server.answer(move |request| {
                    let hit = match at {
                        "" => true,
                        "all" => request.target == SHARES,
                        "user" => request.method == "PROPFIND" && request.target == DAV_ROOT,
                        start => request.target.starts_with(start),
                    };
                    hit.then(|| answer.clone())
                });
            };
            let asked = match member {
                "RequestShare" => yes_after(&session, &shell, member, &person, answers),
                _ => yes_after(&session, &shell, member, &removal, answers),
            };
            refused_as(asked, error);
            clock.advance(QUIET);
        };
        let denied = || dav_status("403 Forbidden");
        let list = |data: &str| ocs("200 OK", 200, data);
        // The server is gone.
        for member in ["RequestShare", "RequestShareRemoval"] {
            refused(member, "", dav_status("503 Service Unavailable"), "Offline");
        }
        refused(
            "RequestShare",
            "all",
            dav_status("503 Service Unavailable"),
            "Offline",
        );
        // All the account's shares cannot be listed.
        for answer in [
            denied(),
            dav_status("404 Not Found"),
            ocs("200 OK", 997, ""),
            dav_respond("200 OK", "", "<ocs>"),
            list("<element/>"),
            list("<element><id>7/..</id></element>"),
            list("<other><id>7</id></other>"),
        ] {
            refused("RequestShare", "all", answer, "Failed");
        }
        // The shares of the file, the recipient or the user id.
        refused("RequestShareRemoval", SHARES, denied(), "Failed");
        refused("RequestShare", SHAREES, denied(), "Failed");
        // Sharing that is gone since the dialog.
        for (member, at) in [("RequestShare", SHAREES), ("RequestShareRemoval", SHARES)] {
            refused(member, at, dav_status("404 Not Found"), "Failed");
        }
        refused("RequestShareRemoval", "user", denied(), "Failed");
        refused(
            "RequestShareRemoval",
            "user",
            dav_status("503 Service Unavailable"),
            "Offline",
        );
        // The id of the file, or the one a share names, is not given.
        let change = (&path, "7", "edit");
        let no_id = |member: &str, without: &dyn Fn()| {
            as_before(&server);
            let asked = match member {
                "RequestShare" => yes_after(&session, &shell, member, &person, without),
                "RequestShareChange" => yes_after(&session, &shell, member, &change, without),
                _ => yes_after(&session, &shell, member, &removal, without),
            };
            refused_as(asked, "Failed");
            clock.advance(QUIET);
        };
        for member in ["RequestShare", "RequestShareChange", "RequestShareRemoval"] {
            no_id(member, &|| server.set_file_id("none"));
        }
        for member in ["RequestShareChange", "RequestShareRemoval"] {
            no_id(member, &|| {
                server.edit_shares("docs/a.txt", "<file_source>4711</file_source>", "")
            });
        }
        only_reads(&server);
    }
}

#[test]
fn after_a_yes_an_unchanged_request_ends_in_no_confirmation_over_the_bus() {
    let (server, session, shell, clock) = asking_session(None);
    let path = session.path("docs/a.txt");
    let unchanged = |asked: Result<(), String>, lists: usize| {
        refused_as(asked, "NoConfirmation");
        assert_eq!(account_lists(&server), lists);
        clock.advance(QUIET);
    };
    as_before(&server);
    // A change of another share, and a folder's share in the account's list.
    let elsewhere = || {
        server.set_shares("docs", &[(1, 1, "Elsewhere")]);
    };
    let body = (&path, "person", "bob", "view");
    unchanged(
        yes_after(&session, &shell, "RequestShare", &body, elsewhere),
        1,
    );
    let body = (&path, "group", "staff", "edit");
    unchanged(yes_after(&session, &shell, "RequestShare", &body, || {}), 2);
    let body = (&path, "public-link", "", "view");
    unchanged(yes_after(&session, &shell, "RequestShare", &body, || {}), 3);
    let body = (&path, "7", "edit");
    unchanged(
        yes_after(&session, &shell, "RequestShareChange", &body, || {}),
        3,
    );
    let body = (&path, "7");
    unchanged(
        yes_after(&session, &shell, "RequestShareRemoval", &body, || {}),
        3,
    );
    only_reads(&server);
}

#[test]
fn after_a_yes_the_request_stays_unfinished_and_counts_as_confirmed_over_the_bus() {
    let (server, session, shell, clock) = asking_session(None);
    as_before(&server);
    let no = || {
        refused_as(session.ask(), "Declined");
        clock.advance(QUIET);
    };
    no();
    no();
    let (arrived, arrival) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let hold = || {
        server.answer(move |request| {
            if request.target == SHARES {
                arrived.send(()).unwrap();
                released.recv().unwrap();
                return Some(dav_status("403 Forbidden"));
            }
            None
        });
    };
    server.answer_normally();
    hold();
    shell.answer(Answer::Later);
    let shown = shell.shown();
    let body = (session.path("docs/a.txt"), "person", "bob", "view");
    let client = &session.client;
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| call::<_, ()>(client, "RequestShare", &body));
        wait_until("the dialog", || shell.shown() > shown);
        shell.say_yes();
        arrival.recv_timeout(Duration::from_secs(20)).unwrap();
        // Long after the dialog closed, and still being checked.
        clock.advance(QUIET);
        assert_eq!(session.ask(), Err(busy()));
        release.send(()).unwrap();
        refused_as(asked.join().unwrap(), "Failed");
    });
    // A yes that led to nothing is a yes: the count starts again.
    server.answer_normally();
    no();
    no();
    no();
    only_reads(&server);
}

/// What a confirmed request is, on a server as [`as_before`]'s.
type Ask = (&'static str, &'static [&'static str]);

const NEW_PERSON: Ask = ("RequestShare", &["person", "bob", "view"]);
const NEW_GROUP: Ask = ("RequestShare", &["group", "staff", "edit"]);
const NEW_LINK: Ask = ("RequestShare", &["public-link", "", "view"]);
const CHANGE: Ask = ("RequestShareChange", &["7", "edit"]);
const REMOVE: Ask = ("RequestShareRemoval", &["7"]);

/// A drive with sending on, and a prompter that says yes.
struct Yes {
    server: DavServer,
    session: Sharing,
    shell: Shell,
    clock: Clock,
}

/// The call of `ask` for the file, from `client`.
fn request(client: &Connection, path: &str, (member, rest): Ask) -> Result<(), String> {
    match rest {
        [a] => call(client, member, &(path, a)),
        [a, b] => call(client, member, &(path, a, b)),
        [a, b, c] => call(client, member, &(path, a, b, c)),
        _ => unreachable!(),
    }
}

impl Yes {
    fn new() -> Self {
        let (server, session, shell, clock) = asking(true);
        as_before(&server);
        Self {
            server,
            session,
            shell,
            clock,
        }
    }

    /// Asks, on the server as it is, and says yes.
    fn ask(&self, ask: Ask) -> Result<(), String> {
        self.clock.advance(QUIET);
        self.shell.answer(Answer::Yes);
        let path = self.session.path("docs/a.txt");
        request(&self.session.client, &path, ask)
    }

    /// The changes sent since there were `before`, without the address of the
    /// sharing API.
    fn sent_since(&self, before: usize) -> Vec<String> {
        let changes = self.server.changes();
        let short = |line: &String| line.replace(SHARES, "");
        changes[before..].iter().map(short).collect()
    }

    /// Asks on a server as [`as_before`]'s, and checks the error or success,
    /// the changes sent and whether the person was warned.
    #[track_caller]
    fn leads_to(&self, ask: Ask, result: Option<&str>, sent: &[&str], warned: bool) {
        let before = self.server.changes().len();
        let warnings = self.shell.warnings().len();
        match (self.ask(ask), result) {
            (Ok(()), None) => {}
            (Err(error), Some(name)) => refused_as::<()>(Err(error), name),
            (got, _) => panic!("{ask:?}: {got:?}, not {result:?}"),
        }
        assert_eq!(self.sent_since(before), sent, "{ask:?}");
        let new = &self.shell.warnings()[warnings..];
        let expected: &[&str] = if warned { &["a.txt"] } else { &[] };
        assert_eq!(new, expected, "{ask:?}");
    }

    /// The server as at first, with nothing made otherwise.
    fn reset(&self) {
        as_before(&self.server);
        self.server.make_as_asked();
    }

    /// Answers the `nth` request from now on that `hit` takes, and only that.
    fn answer_nth(&self, nth: usize, hit: fn(&Received) -> bool, answer: Vec<u8>) {
        let mut seen = 0;
        self.server.answer(move |request| {
            seen += usize::from(hit(request));
            (hit(request) && seen == nth).then(|| answer.clone())
        });
    }
}

const POSTS: &str = "POST  path=docs%2Fa.txt&shareType=0&shareWith=bob&permissions=1";
const PUTS: &str = "PUT /7 permissions=3";
const DELETES: &str = "DELETE /7";

fn is_post(request: &Received) -> bool {
    request.method == "POST" && request.target == SHARES
}

fn is_change(request: &Received) -> bool {
    request.method != "GET" && request.target.starts_with(SHARES)
}

fn reads_one(request: &Received) -> bool {
    request.method == "GET" && request.target.starts_with(&format!("{SHARES}/"))
}

fn lists_all(request: &Received) -> bool {
    request.method == "GET" && request.target == SHARES
}

#[test]
fn a_confirmed_change_is_sent_once_with_only_what_the_dialog_showed_over_the_bus() {
    let yes = Yes::new();
    yes.leads_to(NEW_PERSON, None, &[POSTS], false);
    let shown = dialog(yes.shell.confirms().last().unwrap());
    for pair in pairs(&[("recipient-id", "bob"), ("new-access", "view")]) {
        assert!(shown.contains(&pair), "{shown:?}");
    }
    yes.reset();
    let group = "POST  path=docs%2Fa.txt&shareType=1&shareWith=staff&permissions=3";
    yes.leads_to(NEW_GROUP, None, &[group], false);
    yes.reset();
    yes.leads_to(CHANGE, None, &[PUTS], false);
    yes.reset();
    yes.leads_to(REMOVE, None, &[DELETES], false);
    // A removal is told by the id, also of a file that was renamed meanwhile.
    yes.reset();
    let write = yes.server.writer();
    yes.server.answer(move |request| {
        if is_change(request) {
            write("docs/renamed.txt", "current");
        }
        None
    });
    yes.leads_to(REMOVE, None, &[DELETES], false);
    assert!(yes.shell.links().is_empty());
}

#[test]
fn a_new_public_link_is_only_offered_by_the_prompter_over_the_bus() {
    let yes = Yes::new();
    let new = "POST  path=docs%2Fa.txt&shareType=3&permissions=1";
    // The server adds an expiry and the right to share on.
    yes.leads_to(NEW_LINK, None, &[new], false);
    let address = yes.server.account_url().replace("http://", "https://");
    let account = address.strip_suffix("/remote.php/webdav").unwrap();
    let link = format!("{account}/index.php/s/NewLinkToken1");
    assert_eq!(yes.shell.links(), [link]);
    // Nothing of the drive holds it.
    let mut folders = vec![yes.session.dir.path().to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let content = std::fs::read_to_string(&path).unwrap_or_default();
                assert!(!content.contains("NewLinkToken1"), "{path:?}");
            }
        }
    }

    // A link that was not offered is removed: the offer fails, or there is
    // no usable token.
    yes.shell.offer(Offer::Fail);
    yes.reset();
    yes.leads_to(NEW_LINK, Some("Failed"), &[new, "DELETE /8"], false);
    assert_eq!(yes.shell.links().len(), 2);
    let long = "A".repeat(33);
    let unusable = ["", long.as_str(), "a/b"];
    for token in unusable {
        yes.reset();
        yes.server.make_otherwise("NewLinkToken1", token);
        yes.leads_to(NEW_LINK, Some("Failed"), &[new, "DELETE /8"], false);
    }
    yes.reset();
    yes.server
        .make_otherwise("<token>NewLinkToken1</token>", "");
    yes.leads_to(NEW_LINK, Some("Failed"), &[new, "DELETE /8"], false);
    assert_eq!(yes.shell.links().len(), 2);

    // And if that fails, the person is told.
    yes.reset();
    let denied = dav_status("403 Forbidden");
    yes.server.answer(move |request| {
        let removal = request.method == "DELETE";
        removal.then(|| denied.clone())
    });
    yes.leads_to(NEW_LINK, Some("CheckShare"), &[new, "DELETE /8"], true);
}

#[test]
fn a_link_offer_without_a_reply_keeps_the_request_unfinished_and_removes_the_link_over_the_bus() {
    let yes = Yes::new();
    yes.shell.offer(Offer::Never);
    yes.shell.answer(Answer::Yes);
    let new = "POST  path=docs%2Fa.txt&shareType=3&permissions=1";
    // The reply to the request takes longer than a test client waits.
    let caller = zbus::block_on(connect(&yes.session.bus.address).build()).unwrap();
    let body = (yes.session.path("docs/a.txt"), "public-link", "", "view");
    send_request(&caller, &body);
    wait_until("the offer", || !yes.shell.links().is_empty());
    yes.clock.advance(PAUSE);
    assert_eq!(yes.session.ask(), Err(busy()));
    wait_until("the removal", || yes.server.changes().len() == 2);
    assert_eq!(yes.sent_since(0), [new, "DELETE /8"]);
}

#[test]
fn a_public_link_is_never_changed_to_edit_over_the_bus() {
    // Nextcloud widens an older link without the password or expiry that it
    // enforces on a new one (ADR 0020, measured).
    let yes = Yes::new();
    let path = yes.session.path("docs/a.txt");
    for permissions in [1, 3, 17] {
        yes.server.set_shares("docs/a.txt", &[(3, permissions, "")]);
        refused_as(
            request(&yes.session.client, &path, CHANGE),
            "UnsupportedShare",
        );
        yes.clock.advance(QUIET);
    }
    assert_eq!(yes.shell.shown(), 0);
    assert!(yes.server.changes().is_empty());
    // It can be narrowed.
    yes.server.set_shares("docs/a.txt", &[(3, 19, "")]);
    let view = ("RequestShareChange", &["7", "view"][..]);
    yes.leads_to(view, None, &["PUT /7 permissions=1"], false);
}

#[test]
fn a_refused_change_is_failed_only_if_nothing_changed_over_the_bus() {
    let yes = Yes::new();
    let refused = || ocs("403 Forbidden", 403, "");
    for (ask, sent) in [(NEW_PERSON, POSTS), (CHANGE, PUTS), (REMOVE, DELETES)] {
        yes.reset();
        yes.answer_nth(1, is_change, refused());
        yes.leads_to(ask, Some("Failed"), &[sent], false);
    }
    // The limit on new shares, and a server that requires a password.
    yes.reset();
    yes.answer_nth(1, is_post, dav_status("429 Too Many Requests"));
    yes.leads_to(NEW_PERSON, Some("Failed"), &[POSTS], false);
    yes.reset();
    yes.answer_nth(1, is_post, refused());
    let link = "POST  path=docs%2Fa.txt&shareType=3&permissions=1";
    yes.leads_to(NEW_LINK, Some("Failed"), &[link], false);

    // Something did change, or it cannot be seen whether.
    let more = ocs(
        "200 OK",
        200,
        "<element><id>7</id></element><element><id>9</id></element>",
    );
    for answer in [more, dav_status("403 Forbidden")] {
        yes.reset();
        let refusal = refused();
        let mut lists = 0;
        yes.server.answer(move |request| {
            if is_post(request) {
                return Some(refusal.clone());
            }
            lists += usize::from(lists_all(request));
            (lists_all(request) && lists == 2).then(|| answer.clone())
        });
        yes.leads_to(NEW_PERSON, Some("CheckShare"), &[POSTS], true);
    }
    for (ask, sent) in [(CHANGE, PUTS), (REMOVE, DELETES)] {
        yes.reset();
        let refusal = refused();
        let gone = ocs("404 Not Found", 404, "");
        let mut reads = 0;
        yes.server.answer(move |request| {
            if is_change(request) {
                return Some(refusal.clone());
            }
            reads += usize::from(reads_one(request));
            (reads_one(request) && reads == 2).then(|| gone.clone())
        });
        yes.leads_to(ask, Some("CheckShare"), &[sent], true);
    }
}

#[test]
fn a_change_without_a_clear_answer_or_check_is_to_be_checked_over_the_bus() {
    let yes = Yes::new();
    // A server error, a page of something else, and a lost connection.
    let unclear = [
        dav_status("500 Internal Server Error"),
        dav_respond("200 OK", "", "<html/>"),
        Vec::new(),
    ];
    for answer in unclear {
        for (ask, sent) in [(NEW_PERSON, POSTS), (CHANGE, PUTS), (REMOVE, DELETES)] {
            yes.reset();
            yes.answer_nth(1, is_change, answer.clone());
            // Sent once, and not again.
            yes.leads_to(ask, Some("CheckShare"), &[sent], true);
        }
    }
    // Accepted, but the share cannot be read after it.
    let denied = dav_status("403 Forbidden");
    for (ask, sent, nth) in [
        (NEW_PERSON, POSTS, 1),
        (CHANGE, PUTS, 2),
        (REMOVE, DELETES, 2),
    ] {
        yes.reset();
        yes.answer_nth(nth, reads_one, denied.clone());
        yes.leads_to(ask, Some("CheckShare"), &[sent], true);
    }
    // A removal that is accepted and leaves the share.
    yes.reset();
    yes.answer_nth(1, is_change, ocs("200 OK", 200, ""));
    yes.leads_to(REMOVE, Some("CheckShare"), &[DELETES], true);
}

#[test]
fn a_request_that_cannot_leave_is_offline_over_the_bus() {
    let yes = Yes::new();
    // The server is gone after the last read before sending.
    let hang_up = yes.server.hang_up();
    let mut reads = 0;
    yes.server.answer(move |request| {
        reads += usize::from(reads_one(request));
        if reads_one(request) && reads == 1 {
            hang_up();
        }
        None
    });
    yes.leads_to(REMOVE, Some("Offline"), &[], false);
}

#[test]
fn only_a_new_share_that_grants_more_than_confirmed_is_removed_over_the_bus() {
    let yes = Yes::new();
    // An answer that names a share that was there.
    for ask in [NEW_PERSON, NEW_LINK] {
        yes.reset();
        yes.answer_nth(1, is_post, ocs("200 OK", 200, "<id>7</id><token>t</token>"));
        let link = "POST  path=docs%2Fa.txt&shareType=3&permissions=1";
        let sent = if ask == NEW_PERSON { POSTS } else { link };
        yes.leads_to(ask, Some("CheckShare"), &[sent], true);
    }
    assert!(yes.shell.links().is_empty());

    // Each share made here has the next id.
    let more = [
        ("<permissions>1<", "<permissions>3<"),
        ("<file_source>4711<", "<file_source>4712<"),
        ("<share_with>bob<", "<share_with>carol<"),
        ("<share_type>0<", "<share_type>1<"),
    ];
    for (from, to) in more {
        yes.reset();
        yes.server.make_otherwise(from, to);
        yes.leads_to(NEW_PERSON, Some("Failed"), &[POSTS, "DELETE /8"], false);
    }
    // The removal is refused, or accepted without effect.
    for answer in [dav_status("403 Forbidden"), ocs("200 OK", 200, "")] {
        yes.reset();
        yes.server
            .make_otherwise("<permissions>1<", "<permissions>3<");
        yes.server.answer(move |request| {
            let removal = request.method == "DELETE";
            removal.then(|| answer.clone())
        });
        yes.leads_to(NEW_PERSON, Some("CheckShare"), &[POSTS, "DELETE /8"], true);
    }

    // Less than confirmed, or a changed share that differs: left as it is.
    yes.reset();
    yes.server
        .make_otherwise("<permissions>3<", "<permissions>1<");
    let group = "POST  path=docs%2Fa.txt&shareType=1&shareWith=staff&permissions=3";
    yes.leads_to(NEW_GROUP, Some("CheckShare"), &[group], true);
    for (from, to) in [
        ("<permissions>3<", "<permissions>31<"),
        ("<file_source>4711<", "<file_source>4712<"),
    ] {
        yes.reset();
        yes.server.make_otherwise(from, to);
        yes.leads_to(CHANGE, Some("CheckShare"), &[PUTS], true);
    }
}

#[test]
fn nothing_is_sent_without_a_yes_and_a_share_as_shown_over_the_bus() {
    let yes = Yes::new();
    let path = yes.session.path("docs/a.txt");
    for (answer, error) in [
        (Answer::No, "Declined"),
        (Answer::Fail, "NoConfirmation"),
        (Answer::Text, "NoConfirmation"),
        (Answer::Busy, "Busy"),
    ] {
        yes.clock.advance(PAUSE);
        yes.shell.answer(answer);
        refused_as(request(&yes.session.client, &path, NEW_PERSON), error);
    }
    // The share read by its id is not what the dialog showed, or is gone.
    let element = "<element><id>7</id><share_type>1</share_type><permissions>31</permissions>\
                   <file_source>4711</file_source><share_with>s3cret-id</share_with>\
                   <uid_owner>alice-id</uid_owner></element>";
    for answer in [ocs("200 OK", 200, element), ocs("404 Not Found", 404, "")] {
        for ask in [CHANGE, REMOVE] {
            yes.reset();
            yes.answer_nth(1, reads_one, answer.clone());
            yes.leads_to(ask, Some("Changed"), &[], false);
        }
    }
    assert!(yes.server.changes().is_empty());
}

/// Holds the first request that `hit` takes, until told to go on.
fn hold(
    server: &DavServer,
    hit: fn(&Received) -> bool,
    then: impl Fn(&Received) -> Option<Vec<u8>> + Send + 'static,
) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (arrived, arrival) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let mut held = false;
    server.answer(move |request| {
        if hit(request) && !std::mem::replace(&mut held, true) {
            arrived.send(()).unwrap();
            released.recv().unwrap();
        }
        then(request)
    });
    (arrival, release)
}

fn refuse_removals(request: &Received) -> Option<Vec<u8>> {
    let removal = request.method == "DELETE";
    removal.then(|| dav_status("403 Forbidden"))
}

#[test]
fn a_caller_that_leaves_stops_nothing_once_the_request_is_sent_over_the_bus() {
    let yes = Yes::new();
    let wait = Duration::from_secs(20);
    let body = (yes.session.path("docs/a.txt"), "person", "bob", "view");
    // Before it is sent, leaving sends nothing.
    let (arrival, release) = hold(&yes.server, lists_all, |_| None);
    let leaver = zbus::block_on(connect(&yes.session.bus.address).build()).unwrap();
    yes.shell.answer(Answer::Yes);
    send_request(&leaver, &body);
    arrival.recv_timeout(wait).unwrap();
    leave(leaver, &yes.session.client);
    release.send(()).unwrap();
    wait_until("the request to end", || {
        yes.clock.advance(QUIET);
        yes.shell.answer(Answer::No);
        yes.session.ask() != Err(busy())
    });
    assert!(yes.server.changes().is_empty());

    // Once it is sent, the check, the removal and the warning still happen.
    yes.reset();
    yes.clock.advance(PAUSE);
    yes.server
        .make_otherwise("<permissions>1<", "<permissions>3<");
    let (arrival, release) = hold(&yes.server, is_post, refuse_removals);
    let leaver = zbus::block_on(connect(&yes.session.bus.address).build()).unwrap();
    // Answers that were not used are dropped.
    yes.shell.forget_answers();
    yes.shell.answer(Answer::Yes);
    send_request(&leaver, &body);
    arrival.recv_timeout(wait).unwrap();
    leave(leaver, &yes.session.client);
    assert_eq!(yes.session.ask(), Err(busy()));
    release.send(()).unwrap();
    wait_until("the warning", || !yes.shell.warnings().is_empty());
    assert_eq!(yes.sent_since(0), [POSTS, "DELETE /8"]);
}

#[test]
fn a_drive_that_closes_stops_nothing_once_the_request_is_sent_over_the_bus() {
    let bus = Bus::start();
    let server = DavServer::with(&[("docs/a.txt", "current")]);
    as_before(&server);
    let goa = Goa::start(&bus.address, &[Account::nextcloud("account_1", &server)]);
    let dir = tempfile::tempdir().unwrap();
    let (home, state) = (dir.path().join("home"), dir.path().join("state"));
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&state).unwrap();
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let clock = Clock::new();
    let mut confirmation = clock.confirmation(None, NO_TIMEOUT);
    confirmation.send_share_changes = true;
    let builder = connect(&bus.address);
    let builder = service::serve_with_confirmation(builder, Vec::new(), confirmation);
    let service = zbus::block_on(builder.build()).unwrap();
    let _syncing = zbus::block_on(service::start_syncing(&service, FAST)).unwrap();
    let following = accounts::follow(&service, &home, &state, Duration::from_millis(20));
    let _following = zbus::block_on(following).unwrap();
    let shell = Shell::start(&bus.address);

    let file = home.canonicalize().unwrap().join("Nextcloud/docs/a.txt");
    let file = file.to_str().unwrap().to_owned();
    let served = || call::<_, String>(&client, "GetState", &(&file,)).is_ok();
    let body = (file.clone(), "person", "bob", "view");
    let wait = Duration::from_secs(20);
    // Closing before the request is sent sends nothing.
    for (hit, sent) in [
        (lists_all as fn(&Received) -> bool, vec![]),
        (is_post, vec![POSTS, "DELETE /8"]),
    ] {
        goa.switch_files("account_1", true);
        wait_until("the file", served);
        as_before(&server);
        server.make_otherwise("<permissions>1<", "<permissions>3<");
        clock.advance(PAUSE);
        let (arrival, release) = hold(&server, hit, refuse_removals);
        shell.answer(Answer::Yes);
        std::thread::scope(|scope| {
            let asked = scope.spawn(|| call::<_, ()>(&client, "RequestShare", &body));
            arrival.recv_timeout(wait).unwrap();
            goa.switch_files("account_1", false);
            wait_until("the drive to close", || !served());
            release.send(()).unwrap();
            let error = if sent.is_empty() {
                "Declined"
            } else {
                "CheckShare"
            };
            refused_as(asked.join().unwrap(), error);
        });
        let changes: Vec<_> = server
            .changes()
            .iter()
            .map(|c| c.replace(SHARES, ""))
            .collect();
        assert_eq!(changes, sent);
    }
    assert_eq!(shell.warnings(), ["a.txt"]);
}

#[test]
fn the_service_process_asks_no_program_that_is_not_genuine_over_the_bus() {
    // The built binary takes only installed programs of root for the
    // compositor and the prompter, so these stand-ins, which would say yes,
    // are not asked, and nothing is sent although the service sends.
    let bus = Bus::start();
    let server = DavServer::with(&[("docs/a.txt", "current")]);
    as_before(&server);
    let _goa = Goa::start(&bus.address, &[Account::nextcloud("account_1", &server)]);
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let shell = Shell::start(&bus.address);
    shell.answer(Answer::Yes);
    let person = Person::new();
    let _service = Process::start(&person, &bus, &bus.address);
    let root = person.home.join("Nextcloud");
    wait_for_folder(&client, &root);
    let file = root.join("docs/a.txt");
    let file = file.to_str().unwrap();
    wait_until("the file", || {
        call::<_, String>(&client, "GetState", &(file,)).is_ok()
    });
    refused_as(request(&client, file, NEW_PERSON), "NoConfirmation");
    assert_eq!(shell.shown(), 0);
    assert!(server.changes().is_empty());
    // The installed service sends a change that a yes has confirmed.
    assert!(Confirmation::default().send_share_changes);
}

/// What the server is made to do, the request and its refusal.
type Refusal<'a> = (&'a dyn Fn(&DavServer), Ask, &'a str);

#[test]
fn a_request_that_breaks_a_rule_has_no_dialog_and_sends_nothing_with_sending_on_over_the_bus() {
    let yes = Yes::new();
    let path = yes.session.path("docs/a.txt");
    let edit =
        |server: &DavServer, from: &str, to: &str| server.edit_shares("docs/a.txt", from, to);
    let links = |server: &DavServer| {
        server.set_shares("docs/a.txt", &[(3, 1, ""), (3, 1, "")]);
        edit(server, "for 7", "same\u{200b}");
        edit(server, "for 8", "same\u{200c}");
    };
    let cases: &[Refusal] = &[
        (&|_| {}, ("RequestShareRemoval", &["7/.."]), "NotFound"),
        (&|_| {}, ("RequestShareRemoval", &["8"]), "NotFound"),
        (
            &|s| edit(s, "<file_source>4711", "<file_source>4712"),
            REMOVE,
            "NotFound",
        ),
        (
            &|s| s.set_shares("docs/a.txt", &[(4, 1, "Far")]),
            REMOVE,
            "UnsupportedShare",
        ),
        (
            &|s| s.set_shares("docs/a.txt", &[(6, 1, "Far")]),
            CHANGE,
            "UnsupportedShare",
        ),
        // Neither made by the account nor of a file it owns.
        (
            &|s| edit(s, ">alice-id<", ">carol<"),
            REMOVE,
            "UnsupportedShare",
        ),
        (
            &|s| edit(s, ">alice-id<", ">carol<"),
            CHANGE,
            "UnsupportedShare",
        ),
        (
            &|s| edit(s, "<can_delete>1</can_delete>", ""),
            REMOVE,
            "UnsupportedShare",
        ),
        (
            &|s| edit(s, "<can_edit>1</can_edit>", "<can_edit>0</can_edit>"),
            CHANGE,
            "UnsupportedShare",
        ),
        (
            &|s| {
                s.set_shares("docs/a.txt", &[(0, 1, "Alice")]);
                edit(s, ">s3cret-id<", ">alice-id<");
            },
            REMOVE,
            "UnsupportedShare",
        ),
        (
            &|s| edit(s, ">s3cret-id<", ">s3\u{2028}id<"),
            REMOVE,
            "UnsupportedShare",
        ),
        (&|s| edit(s, ">Staff<", ">a&#10;b<"), REMOVE, "Failed"),
        (&links, REMOVE, "UnsupportedShare"),
        (
            &|s| {
                s.answer(|request| {
                    let asked = request.method == "PROPFIND" && request.target == DAV_ROOT;
                    asked.then(|| dav_status("403 Forbidden"))
                });
            },
            REMOVE,
            "UnsupportedShare",
        ),
        (
            &|_| {},
            ("RequestShare", &["person", "bo", "view"]),
            "UnsupportedShare",
        ),
        (
            &|_| {},
            ("RequestShare", &["group", "bob", "view"]),
            "UnsupportedShare",
        ),
        (
            &|_| {},
            ("RequestShare", &["person", "b\u{200b}ob", "view"]),
            "UnsupportedShare",
        ),
        (
            &|s| s.set_sharees(&[(0, "bob", "B\u{2028}b", true)]),
            NEW_PERSON,
            "Failed",
        ),
        (&|s| s.set_folder("docs/a.txt"), NEW_LINK, "NotFound"),
    ];
    for (arrange, ask, error) in cases {
        yes.reset();
        arrange(&yes.server);
        refused_as(request(&yes.session.client, &path, *ask), error);
    }
    yes.reset();
    let folder = yes.session.path("docs");
    refused_as(request(&yes.session.client, &folder, NEW_LINK), "NotFound");
    yes.session.pin("docs/a.txt").unwrap();
    std::fs::write(&path, "mine").unwrap();
    for ask in [NEW_PERSON, CHANGE, REMOVE] {
        refused_as(request(&yes.session.client, &path, ask), "UnsyncedChanges");
    }
    assert_eq!(yes.shell.shown(), 0);
    assert!(yes.server.changes().is_empty());
}

#[test]
fn a_share_the_account_made_or_of_its_own_file_is_sent_over_the_bus() {
    // The sign-in name is `alice`, the user id `alice-id`.
    let yes = Yes::new();
    for other in ["<uid_owner>", "<uid_file_owner>"] {
        for (ask, sent) in [(CHANGE, PUTS), (REMOVE, DELETES)] {
            yes.reset();
            yes.server.edit_shares(
                "docs/a.txt",
                &format!("{other}alice-id"),
                &format!("{other}carol"),
            );
            yes.leads_to(ask, None, &[sent], false);
        }
    }
}

#[test]
fn without_a_checked_prompter_and_its_own_reply_nothing_is_sent_with_sending_on_over_the_bus() {
    let (server, mut session) = sharing_session();
    let clock = Clock::new();
    let shell = Shell::start(&session.bus.address);
    for role in [Role::Compositor, Role::Prompter] {
        let mut confirmation = clock.confirmation(Some(role), NO_TIMEOUT);
        confirmation.send_share_changes = true;
        session.confirm_with(confirmation);
        shell.answer(Answer::Yes);
        refused_as(session.ask(), "NoConfirmation");
    }
    // The checks of the installed service.
    session.confirm_with(Confirmation {
        send_share_changes: true,
        ..Confirmation::default()
    });
    refused_as(session.ask(), "NoConfirmation");
    let mut confirmation = clock.confirmation(None, NO_TIMEOUT);
    confirmation.send_share_changes = true;
    session.confirm_with(confirmation);
    shell.declare(false);
    refused_as(session.ask(), "NoConfirmation");
    shell.declare(true);
    assert_eq!(shell.shown(), 0);
    shell.forget_answers();

    // A yes from another connection, then the prompter's no.
    shell.answer(Answer::Forged);
    refused_as(session.ask(), "Declined");
    clock.advance(QUIET);
    assert!(server.changes().is_empty());

    // A signal from another connection while the dialog is open.
    shell.answer(Answer::Later);
    let body = (session.path("docs/a.txt"), "person", "bob", "view");
    let client = &session.client;
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| call::<_, ()>(client, "RequestShare", &body));
        wait_until("the dialog", || shell.shown() == 2);
        let other = zbus::block_on(connect(&session.bus.address).build()).unwrap();
        for member in ["Confirmed", "Response"] {
            zbus::block_on(other.emit_signal(
                None::<()>,
                "/org/tuna/Shell/SharePrompter",
                "org.tuna.Shell.SharePrompter1",
                member,
                &true,
            ))
            .unwrap();
        }
        give_it_time();
        assert!(!asked.is_finished());
        assert!(server.changes().is_empty());
        shell.say_yes();
        asked.join().unwrap().unwrap();
    });
}

#[test]
fn every_way_a_dialog_closes_is_followed_by_busy_with_sending_on_over_the_bus() {
    let mut yes = Yes::new();
    let busy_for_ten_seconds = |yes: &Yes| {
        let (shown, sent) = (yes.shell.shown(), yes.server.changes().len());
        assert_eq!(yes.session.ask(), Err(busy()));
        yes.clock.advance(QUIET - Duration::from_millis(1));
        assert_eq!(yes.session.ask(), Err(busy()));
        assert_eq!(
            (yes.shell.shown(), yes.server.changes().len()),
            (shown, sent)
        );
    };
    // Sent, then three without a yes: the pause of ten minutes.
    for _ in 0..2 {
        yes.reset();
        yes.leads_to(NEW_PERSON, None, &[POSTS], false);
        busy_for_ten_seconds(&yes);
    }
    for (answer, error) in [
        (Answer::No, "Declined"),
        (Answer::Fail, "NoConfirmation"),
        (Answer::Text, "NoConfirmation"),
    ] {
        yes.clock.advance(QUIET);
        yes.shell.answer(answer);
        refused_as(yes.session.ask(), error);
        busy_for_ten_seconds(&yes);
    }
    yes.clock.advance(PAUSE - QUIET);
    assert_eq!(yes.session.ask(), Err(busy()));
    yes.clock.advance(QUIET);

    // No answer in time, and the caller leaving.
    let mut confirmation = yes.clock.confirmation(None, Duration::from_millis(300));
    confirmation.send_share_changes = true;
    yes.session.confirm_with(confirmation);
    let sent = yes.server.changes().len();
    yes.shell.answer(Answer::Never);
    refused_as(yes.session.ask(), "Declined");
    busy_for_ten_seconds(&yes);
    let mut confirmation = yes.clock.confirmation(None, NO_TIMEOUT);
    confirmation.send_share_changes = true;
    yes.session.confirm_with(confirmation);
    yes.shell.answer(Answer::Never);
    let shown = yes.shell.shown();
    let other = yes.session.ask_from_another();
    wait_until("the dialog", || yes.shell.shown() > shown);
    let reads = yes.clock.reads();
    zbus::block_on(other.close()).unwrap();
    wait_until("the dialog to close", || yes.clock.reads() > reads);
    busy_for_ten_seconds(&yes);
    assert_eq!(yes.server.changes().len(), sent);
}

#[test]
fn a_file_replaced_after_the_last_read_gets_its_new_share_removed_over_the_bus() {
    let yes = Yes::new();
    let (arrival, release) = hold(&yes.server, is_post, |_| None);
    yes.shell.answer(Answer::Yes);
    let (client, path) = (&yes.session.client, yes.session.path("docs/a.txt"));
    std::thread::scope(|scope| {
        let asked = scope.spawn(|| request(client, &path, NEW_PERSON));
        arrival.recv_timeout(Duration::from_secs(20)).unwrap();
        yes.server.set_file_id("4712");
        release.send(()).unwrap();
        refused_as(asked.join().unwrap(), "Failed");
    });
    assert_eq!(yes.sent_since(0), [POSTS, "DELETE /8"]);
}

#[test]
fn a_restarted_service_does_not_send_a_request_again_over_the_bus() {
    let mut yes = Yes::new();
    yes.answer_nth(1, is_change, Vec::new());
    yes.leads_to(NEW_PERSON, Some("CheckShare"), &[POSTS], true);
    yes.server.answer_normally();
    let mut confirmation = yes.clock.confirmation(None, NO_TIMEOUT);
    confirmation.send_share_changes = true;
    yes.session.confirm_with(confirmation);
    give_it_time();
    assert_eq!(yes.sent_since(0), [POSTS]);
    assert_eq!(yes.shell.shown(), 1);
}

/// Whether any file below `folder` holds one of `secrets`.
fn holds(folder: &Path, secrets: &[&str]) -> bool {
    std::fs::read_dir(folder).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() {
            return holds(&path, secrets);
        }
        let content =
            String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()).into_owned();
        secrets.iter().any(|secret| content.contains(secret))
    })
}

const LINK_TOKEN: &str = "NewLinkToken1";
const RECIPIENT_NAME: &str = "Robert Recipient";

/// Every message on the bus is watched, and the test runs once more as a
/// process of its own, so that all that it writes can be read.
#[test]
fn no_link_or_name_is_returned_stored_or_written_with_sending_on_over_the_bus() {
    const CHILD: &str = "TUNA_SHARE_OUTPUT_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let name = std::thread::current().name().unwrap().to_owned();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let written = [output.stdout, output.stderr].concat();
        let written = String::from_utf8_lossy(&written);
        assert!(output.status.success(), "{written}");
        assert!(written.contains("1 passed"), "{written}");
        for secret in [LINK_TOKEN, RECIPIENT_NAME, "s3cret"] {
            assert!(!written.contains(secret), "{written}");
        }
        return;
    }

    let yes = Yes::new();
    let monitor = zbus::block_on(connect(&yes.session.bus.address).build()).unwrap();
    let mut seen = zbus::MessageStream::from(&monitor);
    zbus::block_on(async {
        let proxy = zbus::fdo::MonitoringProxy::new(&monitor).await.unwrap();
        proxy.become_monitor(&[], 0).await.unwrap();
    });
    let (done, watched) = mpsc::channel();
    std::thread::spawn(move || {
        zbus::block_on(async {
            let mut holding = Vec::new();
            while let Some(Ok(message)) = seen.next().await {
                let header = message.header();
                let member = header.member().map(|member| member.to_string());
                if member.as_deref() == Some("GetStatus") {
                    break;
                }
                for secret in [LINK_TOKEN, RECIPIENT_NAME] {
                    let data: &[u8] = message.data();
                    if data.windows(secret.len()).any(|w| w == secret.as_bytes()) {
                        holding.push((member.clone(), secret));
                    }
                }
            }
            done.send(holding).unwrap();
        });
    });

    let named = || {
        yes.reset();
        yes.server.set_sharees(&[(0, "bob", RECIPIENT_NAME, true)]);
    };
    named();
    yes.ask(NEW_PERSON).unwrap();
    // The request sent is what the dialog showed.
    let shown = dialog(yes.shell.confirms().last().unwrap());
    for pair in pairs(&[
        ("operation", "share"),
        ("recipient-kind", "person"),
        ("recipient-id", "bob"),
        ("recipient-name", RECIPIENT_NAME),
        ("new-access", "view"),
        ("path", "docs/a.txt"),
    ]) {
        assert!(shown.contains(&pair), "{pair:?}");
    }
    assert_eq!(yes.sent_since(0), [POSTS]);
    named();
    yes.ask(NEW_LINK).unwrap();
    named();
    yes.server
        .make_otherwise("<permissions>1<", "<permissions>3<");
    refused_as(yes.ask(NEW_PERSON), "Failed");

    let status: (String, u32) = call(&yes.session.client, "GetStatus", &()).unwrap();
    assert!(!status.0.is_empty());
    let holding = watched.recv_timeout(Duration::from_secs(20)).unwrap();
    let expected = [
        (Some("Confirm".to_owned()), RECIPIENT_NAME),
        (Some("ShowLink".to_owned()), LINK_TOKEN),
        (Some("Confirm".to_owned()), RECIPIENT_NAME),
    ];
    assert_eq!(holding, expected);
    assert!(!holds(
        yes.session.dir.path(),
        &[LINK_TOKEN, RECIPIENT_NAME]
    ));
}
