//! A running service follows the accounts of a stand-in for GNOME Online
//! Accounts, on a private bus, with the WebDAV test server.

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use futures_lite::{future, StreamExt};
use support::bus::{call, connect, Bus};
use support::goa::{self, Account, Goa};
use support::graph::GraphServer;
use support::webdav::DavServer;
use support::{give_it_time, wait_until, FAST, ONCE};
use tuna_clouddrive::accounts::{self, Following};
use tuna_clouddrive::schedule::Schedule;
use tuna_clouddrive::service::{self, Syncing};
use zbus::Connection;

/// The delay of the tests that need no particular one.
const SHORT: Duration = Duration::from_millis(20);

/// A bus, and a home and a state folder.
struct Machine {
    client: Connection,
    home: PathBuf,
    state: PathBuf,
    bus: Bus,
    _dir: tempfile::TempDir,
}

struct Trash(PathBuf);

impl Trash {
    fn take(&self, folder: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.0)?;
        std::fs::rename(folder, self.0.join(folder.file_name().unwrap()))
    }
}

/// A service that follows the accounts.
struct Running {
    following: Following,
    syncing: Syncing,
    service: Connection,
}

impl Machine {
    fn new() -> Self {
        let bus = Bus::start();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (home, state) = (root.join("home"), root.join("state"));
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&state).unwrap();
        Self {
            client: zbus::block_on(connect(&bus.address).build()).unwrap(),
            home,
            state,
            bus,
            _dir: dir,
        }
    }

    fn goa(&self, accounts: &[Account]) -> Goa {
        Goa::start(&self.bus.address, accounts)
    }

    fn run(&self, schedule: Schedule, settle: Duration) -> Running {
        let trash = self.trash();
        self.run_with_trash(schedule, settle, move |folder| trash.take(folder))
    }

    /// A trash of the test's own, beside the home folder.
    fn trash(&self) -> Trash {
        Trash(self.home.with_file_name("trash"))
    }

    fn run_with_trash(
        &self,
        schedule: Schedule,
        settle: Duration,
        trash: impl Fn(&Path) -> std::io::Result<()> + Send + Sync + 'static,
    ) -> Running {
        let builder = service::serve(connect(&self.bus.address), Vec::new());
        zbus::block_on(async {
            let service = builder.build().await.unwrap();
            let syncing = service::start_syncing(&service, schedule).await.unwrap();
            let following = accounts::follow_with_trash(
                &service,
                &self.home,
                &self.state,
                settle,
                Arc::new(trash),
            );
            Running {
                following: following.await.unwrap(),
                syncing,
                service,
            }
        })
    }

    /// As [`run`](Self::run), with the OneDrives at `graph`.
    fn run_with_graph(&self, schedule: Schedule, settle: Duration, graph: &str) -> Running {
        let builder = service::serve(connect(&self.bus.address), Vec::new());
        zbus::block_on(async {
            let service = builder.build().await.unwrap();
            let syncing = service::start_syncing(&service, schedule).await.unwrap();
            let trash = self.trash();
            let following = accounts::follow_with_graph(
                &service,
                &self.home,
                &self.state,
                settle,
                Arc::new(move |folder: &Path| trash.take(folder)),
                graph,
            );
            Running {
                following: following.await.unwrap(),
                syncing,
                service,
            }
        })
    }

    /// As [`run`](Self::run), with placeholders below `data`.
    fn run_with_placeholders(&self, schedule: Schedule, settle: Duration, data: &Path) -> Running {
        let builder = service::serve(connect(&self.bus.address), Vec::new());
        zbus::block_on(async {
            let service = builder.build().await.unwrap();
            let syncing = service::start_syncing(&service, schedule).await.unwrap();
            let trash = self.trash();
            let following = accounts::follow_with_placeholders_and_trash(
                &service,
                &self.home,
                &self.state,
                settle,
                data,
                Arc::new(move |folder: &Path| trash.take(folder)),
            );
            Running {
                following: following.await.unwrap(),
                syncing,
                service,
            }
        })
    }

    /// The names of the listed folders.
    fn folders(&self) -> Vec<String> {
        let folders: Vec<(String, String)> = call(&self.client, "ListFolders", &()).unwrap();
        folders.into_iter().map(|(name, _)| name).collect()
    }

    fn wait_for_folders(&self, names: &[&str]) {
        wait_until(&format!("folders {names:?}"), || self.folders() == names);
    }

    fn status(&self) -> (String, u32) {
        call(&self.client, "GetStatus", &()).unwrap()
    }

    /// `path` is below the home folder.
    fn write(&self, path: &str, content: &str) {
        std::fs::write(self.home.join(path), content).unwrap();
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let entries = std::fs::read_dir(self.home.join(folder)).unwrap();
        let name = |entry: std::io::Result<std::fs::DirEntry>| entry.unwrap().file_name();
        let mut names: Vec<_> = entries
            .map(|entry| name(entry).into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// No store was set aside.
    fn all_stores_are_trusted(&self) -> bool {
        let files = std::fs::read_dir(&self.state).unwrap();
        let mut names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        names.all(|name| !name.contains("rejected"))
    }

    /// The signals of the service with this name.
    fn signals(&self, member: &str) -> zbus::MessageStream {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.tuna.CloudDrive1")
            .member(member)
            .build()
            .unwrap();
        let stream = zbus::MessageStream::for_match_rule(rule, &self.client, None);
        zbus::block_on(stream).unwrap()
    }
}

/// How many signals came that were not read yet.
fn drain(stream: &mut zbus::MessageStream) -> usize {
    let mut count = 0;
    while let Some(message) = zbus::block_on(future::poll_once(stream.next())) {
        message.unwrap().unwrap();
        count += 1;
    }
    count
}

fn wait_for_upload(server: &DavServer, path: &str, content: &str) {
    wait_until(path, || server.read(path).as_deref() == Some(content));
}

/// The next upload waits until something is sent, or the sender is dropped. The
/// receiver tells that it has begun.
fn hold_next_upload(server: &DavServer) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (entered, uploading) = mpsc::channel();
    let (finish, finished) = mpsc::channel::<()>();
    let mut held = false;
    server.answer(move |request| {
        if request.method == "PUT" && !std::mem::replace(&mut held, true) {
            entered.send(()).unwrap();
            let _ = finished.recv();
        }
        None
    });
    (uploading, finish)
}

fn asked(goa: &Goa) -> Vec<String> {
    goa.asked().into_iter().map(|(id, _)| id).collect()
}

const LIMIT: Duration = Duration::from_secs(20);

#[test]
fn an_account_added_while_the_service_runs_gets_a_synced_folder() {
    let machine = Machine::new();
    // Not even Online Accounts runs at first.
    let _running = machine.run(FAST, SHORT);
    give_it_time();
    assert_eq!(machine.folders(), [""; 0]);
    let mut changes = machine.signals("StatusChanged");
    let goa = machine.goa(&[]);
    let server = DavServer::with(&[]);
    // Its first sync fails, so the status of the service changes with it.
    server.answer(|_| Some(support::webdav::status("500 Internal Server Error")));
    goa.add(&Account::nextcloud("a", &server));
    machine.wait_for_folders(&["Nextcloud"]);
    // Where Files shows the account's GVfs mount.
    let locations: Vec<String> = call(&machine.client, "ListLocations", &()).unwrap();
    assert_eq!(locations, [Account::nextcloud("a", &server).uri + "/"]);
    wait_until("the error", || machine.status().0 == "error");
    // The status can be read before its signal arrives.
    wait_until("the signal of the error", || drain(&mut changes) > 0);

    // The error goes with the folder.
    goa.remove("a");
    machine.wait_for_folders(&[]);
    assert_eq!(machine.status(), ("up-to-date".to_owned(), 0));
    wait_until("its signal", || drain(&mut changes) > 0);
    server.answer_normally();
    goa.add(&Account::nextcloud("a", &server));
    machine.wait_for_folders(&["Nextcloud"]);
    machine.write("Nextcloud/a.txt", "one");
    wait_for_upload(&server, "a.txt", "one");
}

#[test]
fn an_account_removed_during_a_transfer_keeps_its_files_and_signals_no_more() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let _running = machine.run(ONCE, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    wait_until("the first sync", || !server.requests().is_empty());

    let (uploading, finish) = hold_next_upload(&server);
    machine.write("Nextcloud/a.txt", "one");
    machine.write("Nextcloud/b.txt", "two");
    for paused in [true, false] {
        call::<_, ()>(&machine.client, "SetPaused", &(paused,)).unwrap();
    }
    uploading.recv_timeout(LIMIT).unwrap();
    goa.remove("a");
    machine.wait_for_folders(&[]);
    assert_eq!(machine.status(), ("up-to-date".to_owned(), 0));
    // A signal sent before the folder went has arrived after this call.
    let mut items = machine.signals("ItemStateChanged");
    give_it_time();
    drain(&mut items);

    // The end of a pause does not bring it back.
    for paused in [true, false] {
        call::<_, ()>(&machine.client, "SetPaused", &(paused,)).unwrap();
    }
    finish.send(()).unwrap();
    // A sync saves what it did at its end.
    let store = machine.state.join("drive-a.json");
    wait_until("the end of the sync", || {
        std::fs::read_to_string(&store).unwrap().contains("a.txt")
    });
    assert_eq!(server.paths(), ["a.txt"], "it ends after the current file");
    assert_eq!(drain(&mut items), 0);
    assert_eq!(machine.names("Nextcloud"), ["a.txt", "b.txt"]);
}

#[test]
fn an_account_switched_off_while_a_folder_is_kept_downloads_no_more() {
    let machine = Machine::new();
    let server = DavServer::with(&[("d/a.txt", "one"), ("d/b.txt", "two")]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let _running = machine.run(ONCE, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    // A folder on disk can be pinned before anything was listed.
    std::fs::create_dir(machine.home.join("Nextcloud/d")).unwrap();

    server.hold_gets("d/a.txt", LIMIT);
    let client = machine.client.clone();
    let folder = format!("{}/d", machine.root("Nextcloud"));
    let pin = std::thread::spawn(move || call::<_, ()>(&client, "Pin", &(folder,)));
    wait_until("the download", || server.waiting_gets("d/a.txt") == 1);
    goa.switch_files("a", false);
    machine.wait_for_folders(&[]);
    server.release_gets("d/a.txt");

    assert!(pin.join().unwrap().is_err());
    let second = server.requests();
    let second = second
        .iter()
        .filter(|r| r.starts_with("GET") && r.ends_with("d/b.txt"));
    assert_eq!(second.count(), 0);
}

#[test]
fn unsynced_files_are_counted_after_the_running_transfer() {
    let machine = Machine::new();
    let servers = [DavServer::with(&[]), DavServer::with(&[])];
    let goa = machine.goa(&[Account::nextcloud("a", &servers[0])]);
    let _running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    let mut signals = machine.signals("UnsyncedCounted");
    let (uploading, finish) = hold_next_upload(&servers[0]);
    call::<_, ()>(&machine.client, "SetPaused", &(true,)).unwrap();
    machine.write("Nextcloud/a.txt", "one");
    machine.write("Nextcloud/b.txt", "two");
    call::<_, ()>(&machine.client, "SetPaused", &(false,)).unwrap();
    uploading.recv_timeout(LIMIT).unwrap();
    goa.remove("a");
    machine.wait_for_folders(&[]);

    // The count does not hold up another account.
    goa.add(&Account::nextcloud("b", &servers[1]));
    machine.wait_for_folders(&["Nextcloud 2"]);
    machine.write("Nextcloud 2/c.txt", "three");
    wait_for_upload(&servers[1], "c.txt", "three");
    assert_eq!(drain(&mut signals), 0);

    finish.send(()).unwrap();
    let mut message = None;
    wait_until("the count", || {
        message = zbus::block_on(future::poll_once(signals.next()));
        message.is_some()
    });
    let message = message.flatten().unwrap().unwrap();
    let (root, files): (String, i64) = message.body().deserialize().unwrap();
    let expected = machine.home.join("Nextcloud");
    assert_eq!((root.as_str(), files), (expected.to_str().unwrap(), 1));
    assert_eq!(machine.names("Nextcloud"), ["a.txt", "b.txt"]);
}

#[test]
fn an_account_that_needs_attention_is_closed_until_it_does_not() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let _running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    let set_attention: fn(&mut Account, bool) = |account, on| account.attention_needed = on;
    let set_any_certificate: fn(&mut Account, bool) = |account, on| account.accept_ssl_errors = on;
    for (content, set) in [("one", set_attention), ("two", set_any_certificate)] {
        goa.change("a", |account| set(account, true));
        machine.wait_for_folders(&[]);
        machine.write("Nextcloud/a.txt", content);
        give_it_time();
        assert_ne!(server.read("a.txt").as_deref(), Some(content));
        goa.change("a", |account| set(account, false));
        machine.wait_for_folders(&["Nextcloud"]);
        wait_for_upload(&server, "a.txt", content);
    }
    assert_eq!(machine.names(""), ["Nextcloud"]);
    assert_eq!(machine.names("Nextcloud"), ["a.txt"]);
}

#[test]
fn a_change_that_does_not_matter_neither_reopens_a_drive_nor_asks_again() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let _running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    // A new password alone does not matter either.
    goa.change("a", |account| account.password = None);
    give_it_time();
    assert_eq!(machine.folders(), ["Nextcloud"]);
    // This one shows that the accounts are listed again.
    goa.add(&Account::nextcloud("b", &server));
    machine.wait_for_folders(&["Nextcloud", "Nextcloud 2"]);
    assert_eq!(asked(&goa), ["a", "b"]);
}

#[test]
fn a_burst_of_changes_is_one() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    // Long enough for the changes below on a slow machine.
    let _running = machine.run(FAST, Duration::from_secs(2));
    machine.wait_for_folders(&["Nextcloud"]);
    for on in [false, true, false, true] {
        goa.switch_files("a", on);
    }
    goa.add(&Account::nextcloud("b", &server));
    machine.wait_for_folders(&["Nextcloud", "Nextcloud 2"]);
    assert_eq!(asked(&goa), ["a", "b"]);
}

#[test]
fn a_restart_of_online_accounts_closes_nothing() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let account = |id| Account::nextcloud(id, &server);
    let goa = machine.goa(&[account("a")]);
    let _running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    drop(goa);
    give_it_time();
    assert_eq!(machine.folders(), ["Nextcloud"]);
    machine.write("Nextcloud/a.txt", "one");
    wait_for_upload(&server, "a.txt", "one");

    // One that cannot list its accounts does not count either.
    let broken = goa::broken(&machine.bus.address);
    give_it_time();
    assert_eq!(machine.folders(), ["Nextcloud"]);
    zbus::block_on(broken.close()).unwrap();

    let goa = machine.goa(&[account("a"), account("b")]);
    machine.wait_for_folders(&["Nextcloud", "Nextcloud 2"]);
    assert_eq!(asked(&goa), ["b"]);
    // The signals of the new one count.
    goa.remove("a");
    machine.wait_for_folders(&["Nextcloud 2"]);
}

#[test]
fn an_account_back_during_a_transfer_waits_for_the_end_of_its_old_drive() {
    let machine = Machine::new();
    let servers = [DavServer::with(&[]), DavServer::with(&[])];
    let goa = machine.goa(&[Account::nextcloud("a", &servers[0])]);
    let _running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    let (uploading, finish) = hold_next_upload(&servers[0]);
    machine.write("Nextcloud/a.txt", "one");
    uploading.recv_timeout(LIMIT).unwrap();
    goa.switch_files("a", false);
    machine.wait_for_folders(&[]);
    goa.switch_files("a", true);

    // Meanwhile another account is not delayed.
    goa.add(&Account::nextcloud("b", &servers[1]));
    machine.wait_for_folders(&["Nextcloud 2"]);
    give_it_time();
    assert_eq!(machine.folders(), ["Nextcloud 2"]);
    assert_eq!(asked(&goa), ["a", "b"]);

    machine.write("Nextcloud/b.txt", "two");
    finish.send(()).unwrap();
    machine.wait_for_folders(&["Nextcloud 2", "Nextcloud"]);
    wait_for_upload(&servers[0], "b.txt", "two");
    assert_eq!(servers[0].paths(), ["a.txt", "b.txt"]);
    assert_eq!(machine.names("Nextcloud"), ["a.txt", "b.txt"]);
    assert!(machine.all_stores_are_trusted());
}

#[test]
fn an_account_added_while_paused_starts_paused() {
    let machine = Machine::new();
    let goa = machine.goa(&[]);
    let _running = machine.run(ONCE, SHORT);
    let paused = |paused: bool| call::<_, ()>(&machine.client, "SetPaused", &(paused,)).unwrap();
    // Without any folder.
    paused(true);
    assert_eq!(machine.status(), ("paused".to_owned(), 0));
    let server = DavServer::with(&[]);
    goa.add(&Account::nextcloud("a", &server));
    machine.wait_for_folders(&["Nextcloud"]);
    machine.write("Nextcloud/a.txt", "one");
    give_it_time();
    assert_eq!(server.requests(), [""; 0]);
    assert_eq!(machine.status(), ("paused".to_owned(), 1));
    paused(false);
    wait_for_upload(&server, "a.txt", "one");
}

#[test]
fn a_stuck_account_does_not_delay_another() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let account = |id| Account::nextcloud(id, &server);
    let goa = machine.goa(&[account("a"), account("b")]);
    goa.set_stuck("a", true);
    let _running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    assert!(machine.state.join("drive-b.json").exists());
    goa.add(&account("c"));
    machine.wait_for_folders(&["Nextcloud", "Nextcloud 2"]);
    goa.remove("b");
    machine.wait_for_folders(&["Nextcloud 2"]);
    // Still the first question.
    let calls = asked(&goa);
    assert_eq!(calls.iter().filter(|id| *id == "a").count(), 1);
    goa.set_stuck("a", false);
    machine.wait_for_folders(&["Nextcloud 2", "Nextcloud 3"]);
}

#[test]
fn an_account_switched_off_while_its_password_is_awaited_gets_no_folder() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    goa.set_stuck("a", true);
    let _running = machine.run(FAST, SHORT);
    wait_until("the question", || !goa.asked().is_empty());
    goa.switch_files("a", false);
    // This one shows that the change was seen.
    goa.add(&Account::nextcloud("b", &server));
    machine.wait_for_folders(&["Nextcloud"]);
    goa.set_stuck("a", false);
    give_it_time();
    assert_eq!(machine.folders(), ["Nextcloud"]);
    assert_eq!(machine.names(""), ["Nextcloud"]);
    assert!(!machine.state.join("drive-a.json").exists());
}

#[test]
fn a_changed_address_opens_the_folder_again_and_holds_its_files() {
    let machine = Machine::new();
    let servers = [DavServer::with(&[]), DavServer::with(&[("new.txt", "x")])];
    let goa = machine.goa(&[Account::nextcloud("a", &servers[0])]);
    let _running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    machine.write("Nextcloud/a.txt", "one");
    wait_for_upload(&servers[0], "a.txt", "one");
    let mut held = machine.signals("HeldFilesChanged");

    let uri = Account::nextcloud("a", &servers[1]).uri;
    goa.change("a", |account| account.uri = uri);
    let file = machine.home.join("Nextcloud/new.txt");
    let state = || call::<_, String>(&machine.client, "GetState", &(file.to_str().unwrap(),));
    wait_until("the new server", || state().as_deref() == Ok("online-only"));
    give_it_time();
    assert_eq!(machine.folders(), ["Nextcloud"]);
    assert_eq!(servers[1].paths(), ["new.txt"]);
    assert_eq!(machine.names("Nextcloud"), ["a.txt"]);
    assert_eq!(asked(&goa), ["a", "a"]);
    // Told once, however often it syncs, and again when the folder goes.
    assert_eq!(drain(&mut held), 1);
    goa.remove("a");
    machine.wait_for_folders(&[]);
    wait_until("the end of the held files", || drain(&mut held) == 1);
}

#[test]
fn a_damaged_names_file_closes_only_what_is_gone_and_opens_nothing() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let account = |id| Account::nextcloud(id, &server);
    let goa = machine.goa(&[account("a"), account("b")]);
    let _running = machine.run(FAST, SHORT);
    wait_until("both", || machine.folders().len() == 2);
    let file = machine.state.join("folders.json");
    let good = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, "{").unwrap();
    goa.add(&account("c"));
    goa.switch_files("a", false);
    wait_until("one is gone", || machine.folders().len() == 1);
    goa.switch_files("a", true);
    give_it_time();
    assert_eq!(machine.folders().len(), 1);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{");
    assert_eq!(machine.names(""), ["Nextcloud", "Nextcloud 2"]);

    std::fs::write(&file, good).unwrap();
    goa.change("b", |_| {});
    wait_until("all", || machine.folders().len() == 3);
    let mut calls = asked(&goa);
    calls.sort();
    assert_eq!(calls, ["a", "a", "b", "c"]);
}

#[test]
fn only_signals_of_online_accounts_count() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    goa.change_silently("a", |account| account.attention_needed = true);
    // Sent to the service itself, the bus delivers it whatever was subscribed.
    let to = running.service.unique_name().unwrap().as_str();
    goa.signal_change(&machine.client, Some(to), "a");
    give_it_time();
    assert_eq!(machine.folders(), ["Nextcloud"]);
    goa.change("a", |_| {});
    machine.wait_for_folders(&[]);
}

#[test]
fn dropping_the_handle_stops_following_and_releases_the_connection() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    // Also with a question that is not answered.
    goa.set_stuck("b", true);
    goa.add(&Account::nextcloud("b", &server));
    wait_until("the question", || goa.asked().len() == 2);
    drop(running.following);
    goa.remove("a");
    give_it_time();
    assert_eq!(machine.folders(), ["Nextcloud"], "it is still served");
    drop(running.syncing);
    let (done, stopped) = mpsc::channel();
    std::thread::spawn(move || {
        zbus::block_on(running.service.graceful_shutdown());
        done.send(()).unwrap();
    });
    stopped.recv_timeout(LIMIT).expect("nothing keeps it open");
}

#[test]
fn following_ends_when_the_connection_closes() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let first = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    zbus::block_on(first.service.close()).unwrap();
    // The handles of the first are still held.
    let _second = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    goa.remove("a");
    machine.wait_for_folders(&[]);
}

/// Calls about the folder of an account that is gone.
impl Machine {
    fn root(&self, folder: &str) -> String {
        self.home.join(folder).to_str().unwrap().to_owned()
    }

    fn unsynced(&self, root: &str) -> Result<Vec<String>, String> {
        call(&self.client, "ListUnsynced", &(root,))
    }

    /// Waits until `Follower::advance_slot` has called `offer_removal` for
    /// `root`, so `ListUnsynced` and `RemoveFolder` no longer fail with
    /// `InvalidPath`.
    fn wait_for_removal_offer(&self, root: &str) {
        wait_until("removal offered", || !is_invalid_path(&self.unsynced(root)));
    }

    fn remove_folder(&self, root: &str, unsynced: &[String]) -> Result<(), String> {
        call(&self.client, "RemoveFolder", &(root, unsynced))
    }

    fn pause(&self, paused: bool) {
        call::<_, ()>(&self.client, "SetPaused", &(paused,)).unwrap();
    }

    fn stored(&self) -> (String, bool) {
        let names = std::fs::read_to_string(self.state.join("folders.json")).unwrap();
        (names, self.state.join("drive-a.json").exists())
    }
}

fn is_invalid_path<T>(result: &Result<T, String>) -> bool {
    matches!(
        result,
        Err(error) if error.starts_with("org.tuna.CloudDrive.Error.InvalidPath:")
    )
}

#[track_caller]
fn refused<T: std::fmt::Debug>(result: Result<T, String>, error: &str) {
    let found = result.expect_err("a refusal");
    let name = format!("org.tuna.CloudDrive.Error.{error}:");
    assert!(found.starts_with(&name), "{found}");
}

/// Account `a` with a folder, on a service that syncs often.
fn with_folder(files: &[(&str, &str)]) -> (Machine, DavServer, Goa, Running) {
    let machine = Machine::new();
    let server = DavServer::with(files);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    (machine, server, goa, running)
}

#[test]
fn removal_moves_a_synced_folder_and_the_account_starts_over() {
    let (machine, server, goa, _running) = with_folder(&[]);
    machine.write("Nextcloud/a.txt", "one");
    wait_for_upload(&server, "a.txt", "one");
    goa.switch_files("a", false);
    machine.wait_for_folders(&[]);

    let root = machine.root("Nextcloud");
    machine.wait_for_removal_offer(&root);
    assert_eq!(machine.unsynced(&root), Ok(Vec::new()));
    assert_eq!(machine.remove_folder(&root, &[]), Ok(()));
    assert!(!Path::new(&root).exists());
    let trashed = machine.trash().0.join("Nextcloud/a.txt");
    assert_eq!(std::fs::read_to_string(trashed).unwrap(), "one");
    let (names, store) = machine.stored();
    assert!(!names.contains("Nextcloud") && !store, "{names}");
    refused(machine.unsynced(&root), "InvalidPath");
    refused(machine.remove_folder(&root, &[]), "InvalidPath");

    goa.switch_files("a", true);
    machine.wait_for_folders(&["Nextcloud"]);
    refused(machine.remove_folder(&root, &[]), "InvalidPath");
    machine.write("Nextcloud/b.txt", "two");
    wait_for_upload(&server, "b.txt", "two");
    assert_eq!(server.paths(), ["a.txt", "b.txt"]);
    assert!(!server.requests().iter().any(|r| r.starts_with("DELETE")));
    assert!(machine.all_stores_are_trusted());
}

#[test]
fn removal_moves_unsynced_files_only_as_listed() {
    let (machine, server, goa, _running) = with_folder(&[]);
    machine.pause(true);
    machine.write("Nextcloud/b.txt", "two");
    machine.write("Nextcloud/a.txt", "one");
    goa.remove("a");
    machine.wait_for_folders(&[]);

    let root = machine.root("Nextcloud");
    machine.wait_for_removal_offer(&root);
    let file = |name: &str| format!("{root}/{name}");
    let listed = machine.unsynced(&root).unwrap();
    assert_eq!(listed, [file("a.txt"), file("b.txt")]);
    for wrong in [
        vec![],
        vec![file("a.txt")],
        vec![file("a.txt"), file("a.txt")],
        vec![file("a.txt"), file("b.txt"), file("c.txt")],
        vec![file("a.txt"), "/elsewhere/b.txt".to_owned()],
    ] {
        refused(machine.remove_folder(&root, &wrong), "UnsyncedChanged");
    }
    // Saved after the list was read.
    machine.write("Nextcloud/c.txt", "three");
    refused(machine.remove_folder(&root, &listed), "UnsyncedChanged");
    assert_eq!(machine.names("Nextcloud"), ["a.txt", "b.txt", "c.txt"]);

    let mut listed = machine.unsynced(&root).unwrap();
    listed.reverse();
    assert_eq!(machine.remove_folder(&root, &listed), Ok(()));
    assert!(!Path::new(&root).exists());
    for (name, content) in [("a.txt", "one"), ("b.txt", "two"), ("c.txt", "three")] {
        let trashed = machine.trash().0.join("Nextcloud").join(name);
        assert_eq!(std::fs::read_to_string(trashed).unwrap(), content);
    }
    assert_eq!(server.paths(), [""; 0]);
}

#[test]
fn a_mounted_folder_cannot_be_removed() {
    use std::os::unix::fs::PermissionsExt;
    let machine = Machine::new();
    let root_folder = machine.home.join("Nextcloud");
    std::fs::create_dir(&root_folder).unwrap();
    std::fs::set_permissions(&root_folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    let names = r#"{"version":2,"folders":{"a":"Nextcloud"},"layouts":{"a":{"layout":"mounted","inode":1}}}"#;
    std::fs::write(machine.state.join("folders.json"), names).unwrap();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let _running = machine.run(FAST, SHORT);
    let root = machine.root("Nextcloud");
    wait_until("the refusal", || {
        machine
            .remove_folder(&root, &[])
            .is_err_and(|error| error.starts_with("org.tuna.CloudDrive.Error.Failed:"))
    });
    goa.remove("a");
    give_it_time();
    refused(machine.remove_folder(&root, &[]), "Failed");
    assert_eq!(machine.folders(), [""; 0]);
    assert!(Path::new(&root).is_dir());
    assert_eq!(machine.stored(), (names.to_owned(), false));
}

/// Records account `a` with a mounted folder that has a file, in `state` with
/// its content folder below `data`.
fn record_mounted(home: &Path, state: &Path, data: &Path) {
    use std::os::unix::fs::MetadataExt;
    let content = data.join("a/files");
    std::fs::create_dir_all(&content).unwrap();
    std::fs::write(content.join("kept.txt"), "kept").unwrap();
    let inode = content.metadata().unwrap().ino();
    std::fs::create_dir(home.join("Nextcloud")).unwrap();
    std::fs::create_dir_all(state).unwrap();
    let names = format!(
        r#"{{"version":2,"folders":{{"a":"Nextcloud"}},"layouts":{{"a":{{"layout":"mounted","inode":{inode}}}}}}}"#
    );
    std::fs::write(state.join("folders.json"), names).unwrap();
}

#[test]
fn a_mounted_folder_that_was_moved_back_can_be_removed() {
    let machine = Machine::new();
    let data = machine.home.with_file_name("data");
    record_mounted(&machine.home, &machine.state, &data);
    accounts::leave_placeholders(&machine.home, &machine.state, &data);
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let _running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    goa.remove("a");
    machine.wait_for_folders(&[]);
    let root = machine.root("Nextcloud");
    machine.wait_for_removal_offer(&root);
    let unsynced = machine.unsynced(&root).unwrap();
    assert_eq!(machine.remove_folder(&root, &unsynced), Ok(()));
    assert!(!Path::new(&root).exists());
}

#[test]
fn an_account_without_a_drive_is_moved_back() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let data = machine.home.with_file_name("data");
    record_mounted(&machine.home, &machine.state, &data);
    let (root, content) = (machine.home.join("Nextcloud"), data.join("a/files"));
    let account = Account::nextcloud("a", &server);
    // Online Accounts is still waiting for the keyring: no password yet.
    let goa = machine.goa(&[account]);
    goa.set_stuck("a", true);
    let _running = machine.run_with_placeholders(FAST, SHORT, &data);
    wait_until("the question", || asked(&goa) == ["a"]);
    give_it_time();
    assert!(
        content.join("kept.txt").exists(),
        "moved while it was asked"
    );
    assert!(!root.join("kept.txt").exists());

    // The account cannot be used any more: it has no drive and none is due.
    goa.change("a", |account| account.attention_needed = true);
    let real = r#"{"version":1,"folders":{"a":"Nextcloud"}}"#;
    wait_until("moved back", || machine.stored().0 == real);
    assert!(!content.exists());
    assert_eq!(
        std::fs::read_to_string(root.join("kept.txt")).unwrap(),
        "kept"
    );
    assert_eq!(machine.folders(), [""; 0]);
}

/// The try to open a drive may end long after the listing, with no signal of
/// Online Accounts: the folder is moved back then, once.
#[test]
fn an_account_whose_password_fails_later_is_moved_back() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let data = machine.home.with_file_name("data");
    record_mounted(&machine.home, &machine.state, &data);
    let (root, content) = (machine.home.join("Nextcloud"), data.join("a/files"));
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    goa.set_stuck("a", true);
    let _running = machine.run_with_placeholders(FAST, SHORT, &data);
    wait_until("the question", || asked(&goa) == ["a"]);
    give_it_time();
    assert!(content.join("kept.txt").exists(), "moved while asked");

    // The keyring has no password after all: the answer is an error, and
    // nothing else is signalled.
    goa.change_silently("a", |account| account.password = None);
    goa.set_stuck("a", false);
    let real = r#"{"version":1,"folders":{"a":"Nextcloud"}}"#;
    wait_until("moved back", || machine.stored().0 == real);
    assert!(!content.exists());
    assert_eq!(
        std::fs::read_to_string(root.join("kept.txt")).unwrap(),
        "kept"
    );
    assert_eq!(machine.folders(), [""; 0]);
}

#[test]
fn removal_is_refused_if_the_unsynced_files_cannot_be_told() {
    use std::os::unix::ffi::OsStrExt;
    let (machine, _server, goa, _running) = with_folder(&[]);
    machine.pause(true);
    let name = std::ffi::OsStr::from_bytes(b"\xff");
    std::fs::write(machine.home.join("Nextcloud").join(name), "one").unwrap();
    goa.remove("a");
    machine.wait_for_folders(&[]);
    let root = machine.root("Nextcloud");
    machine.wait_for_removal_offer(&root);
    let before = machine.stored();
    refused(machine.unsynced(&root), "Failed");
    refused(machine.remove_folder(&root, &[]), "Failed");
    assert!(Path::new(&root).join(name).exists());
    assert_eq!(machine.stored(), before);
}

#[test]
fn removal_that_cannot_use_the_trash_changes_nothing() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let works = Arc::new(AtomicBool::new(false));
    let (trash, working) = (machine.trash(), works.clone());
    let _running = machine.run_with_trash(FAST, SHORT, move |folder| {
        if working.load(Ordering::SeqCst) {
            trash.take(folder)
        } else {
            Err(std::io::ErrorKind::Unsupported.into())
        }
    });
    machine.wait_for_folders(&["Nextcloud"]);
    machine.write("Nextcloud/a.txt", "one");
    wait_for_upload(&server, "a.txt", "one");
    goa.remove("a");
    machine.wait_for_folders(&[]);

    let root = machine.root("Nextcloud");
    machine.wait_for_removal_offer(&root);
    let before = machine.stored();
    assert_eq!(machine.unsynced(&root), Ok(Vec::new()));
    refused(machine.remove_folder(&root, &[]), "Failed");
    assert_eq!(machine.names("Nextcloud"), ["a.txt"]);
    assert_eq!(machine.stored(), before);
    works.store(true, Ordering::SeqCst);
    assert_eq!(machine.remove_folder(&root, &[]), Ok(()));
}

#[test]
fn removal_is_only_of_a_folder_closed_for_a_removed_or_disabled_account() {
    let (machine, _server, goa, _running) = with_folder(&[]);
    let root = machine.root("Nextcloud");
    let not_removable = |root: &str| {
        refused(machine.unsynced(root), "InvalidPath");
        refused(machine.remove_folder(root, &[]), "InvalidPath");
    };
    // Open.
    not_removable(&root);
    not_removable(machine.home.to_str().unwrap());
    // Closed for another reason, also if the account goes later.
    goa.change("a", |account| account.attention_needed = true);
    machine.wait_for_folders(&[]);
    not_removable(&root);
    goa.change("a", |account| account.attention_needed = false);
    machine.wait_for_folders(&["Nextcloud"]);
    // Switched on again.
    goa.switch_files("a", false);
    machine.wait_for_folders(&[]);
    machine.wait_for_removal_offer(&root);
    assert_eq!(machine.unsynced(&root), Ok(Vec::new()));
    goa.switch_files("a", true);
    machine.wait_for_folders(&["Nextcloud"]);
    not_removable(&root);
    assert!(Path::new(&root).is_dir());
}

#[test]
fn removal_under_way_holds_back_an_account_that_is_switched_on_again() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let (entered, moving) = mpsc::channel();
    let (finish, finished) = mpsc::channel::<()>();
    let finished = std::sync::Mutex::new(finished);
    let trash = machine.trash();
    let _running = machine.run_with_trash(FAST, SHORT, move |folder| {
        entered.send(()).unwrap();
        let _ = finished.lock().unwrap().recv();
        trash.take(folder)
    });
    machine.wait_for_folders(&["Nextcloud"]);
    goa.switch_files("a", false);
    machine.wait_for_folders(&[]);
    let root = machine.root("Nextcloud");
    machine.wait_for_removal_offer(&root);
    std::thread::scope(|scope| {
        let removal = scope.spawn(|| machine.remove_folder(&root, &[]));
        moving.recv_timeout(LIMIT).unwrap();
        goa.switch_files("a", true);
        give_it_time();
        assert_eq!(machine.folders(), [""; 0]);
        finish.send(()).unwrap();
        assert_eq!(removal.join().unwrap(), Ok(()));
    });
    machine.wait_for_folders(&["Nextcloud"]);
    assert!(Path::new(&root).is_dir());
    machine.write("Nextcloud/a.txt", "one");
    wait_for_upload(&server, "a.txt", "one");
}

#[test]
fn removal_waiting_for_a_transfer_is_refused_once_the_account_is_back() {
    let machine = Machine::new();
    let servers = [DavServer::with(&[]), DavServer::with(&[])];
    let goa = machine.goa(&[Account::nextcloud("a", &servers[0])]);
    let _running = machine.run(FAST, SHORT);
    machine.wait_for_folders(&["Nextcloud"]);
    let (uploading, finish) = hold_next_upload(&servers[0]);
    machine.write("Nextcloud/a.txt", "one");
    uploading.recv_timeout(LIMIT).unwrap();
    goa.switch_files("a", false);
    machine.wait_for_folders(&[]);
    let root = machine.root("Nextcloud");
    // `ListUnsynced` would wait on the held upload, so retry `RemoveFolder`
    // while `offer_removal` has not run yet.
    let waiting = AtomicBool::new(true);
    std::thread::scope(|scope| {
        let removal = scope.spawn(|| loop {
            let result = machine.remove_folder(&root, &[]);
            if !waiting.load(Ordering::SeqCst) || !is_invalid_path(&result) {
                break result;
            }
            std::thread::sleep(Duration::from_millis(5));
        });
        give_it_time();
        waiting.store(false, Ordering::SeqCst);
        goa.switch_files("a", true);
        // Shows that the change was seen.
        goa.add(&Account::nextcloud("b", &servers[1]));
        machine.wait_for_folders(&["Nextcloud 2"]);
        finish.send(()).unwrap();
        refused(removal.join().unwrap(), "InvalidPath");
    });
    machine.wait_for_folders(&["Nextcloud 2", "Nextcloud"]);
    assert_eq!(machine.names("Nextcloud"), ["a.txt"]);
}

/// The service as a process of its own, killed when dropped.
struct Process(Option<Child>);

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn a_mounted_folder_is_moved_back_by_a_service_without_the_option() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let _goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let base = machine.home.parent().unwrap().to_owned();
    let (state, data) = (base.join("xdg-state"), base.join("xdg-data"));
    record_mounted(
        &machine.home,
        &state.join("tuna-clouddrive"),
        &data.join("tuna-clouddrive"),
    );
    let child = Command::new(env!("CARGO_BIN_EXE_tuna-clouddrive"))
        .env("HOME", &machine.home)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_DATA_HOME", &data)
        .env("DBUS_SESSION_BUS_ADDRESS", &machine.bus.address)
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .spawn()
        .unwrap();
    let _process = Process(Some(child));
    wait_until("the folder", || {
        let folders = call::<_, Vec<(String, String)>>(&machine.client, "ListFolders", &());
        folders.is_ok_and(|folders| folders.len() == 1)
    });
    let kept = machine.home.join("Nextcloud/kept.txt");
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "kept");
    let names = std::fs::read_to_string(state.join("tuna-clouddrive/folders.json")).unwrap();
    assert_eq!(names, r#"{"version":1,"folders":{"a":"Nextcloud"}}"#);
}

#[test]
fn a_mounted_folder_that_cannot_be_mounted_stays_a_real_one() {
    let machine = Machine::new();
    let server = DavServer::with(&[("a.txt", "one")]);
    let _goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let base = machine.home.parent().unwrap().to_owned();
    let (state, data) = (base.join("xdg-state"), base.join("xdg-data"));
    let child = Command::new(env!("CARGO_BIN_EXE_tuna-clouddrive"))
        .arg("--placeholders")
        .env("HOME", &machine.home)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_DATA_HOME", &data)
        .env("DBUS_SESSION_BUS_ADDRESS", &machine.bus.address)
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        // The mount itself fails.
        .env("FUSERMOUNT_PATH", "/nonexistent/fusermount3")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut process = Process(Some(child));
    wait_until("the folder", || {
        let folders = call::<_, Vec<(String, String)>>(&machine.client, "ListFolders", &());
        folders.is_ok_and(|folders| folders.len() == 1)
    });

    let root = machine.home.join("Nextcloud");
    let names = std::fs::read_to_string(state.join("tuna-clouddrive/folders.json")).unwrap();
    assert_eq!(names, r#"{"version":1,"folders":{"a":"Nextcloud"}}"#);
    // As any new folder.
    let other = base.join("other");
    std::fs::create_dir(&other).unwrap();
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&root), mode(&other));
    // The drive's files are in the folder itself.
    let file = root.join("a.txt");
    wait_until("the file", || {
        call::<_, ()>(&machine.client, "Pin", &(file.to_str().unwrap(),)).is_ok()
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");
    let content = data.join("tuna-clouddrive/a/files");
    assert_eq!(std::fs::read_dir(content).unwrap().count(), 0);

    let mut child = process.0.take().unwrap();
    child.kill().unwrap();
    let output = child.wait_with_output().unwrap();
    let errors = String::from_utf8(output.stderr).unwrap();
    assert!(errors.contains("cannot mount a new folder"), "{errors}");
}

#[test]
fn an_existing_folder_that_cannot_be_mounted_stays_a_real_one() {
    use std::os::unix::fs::MetadataExt;
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let _goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let base = machine.home.parent().unwrap().to_owned();
    let (state, data) = (base.join("xdg-state"), base.join("xdg-data"));
    // A real folder from an earlier start, with a file in it.
    let root = machine.home.join("Nextcloud");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("kept.txt"), "kept").unwrap();
    let inode = root.metadata().unwrap().ino();
    std::fs::create_dir_all(state.join("tuna-clouddrive")).unwrap();
    let names = r#"{"version":1,"folders":{"a":"Nextcloud"}}"#;
    std::fs::write(state.join("tuna-clouddrive/folders.json"), names).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_tuna-clouddrive"))
        .arg("--placeholders")
        .env("HOME", &machine.home)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_DATA_HOME", &data)
        .env("DBUS_SESSION_BUS_ADDRESS", &machine.bus.address)
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        // The mount itself fails, after the folder was moved.
        .env("FUSERMOUNT_PATH", "/nonexistent/fusermount3")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut process = Process(Some(child));
    wait_until("the folder", || {
        let folders = call::<_, Vec<(String, String)>>(&machine.client, "ListFolders", &());
        folders.is_ok_and(|folders| folders.len() == 1)
    });

    let stored = std::fs::read_to_string(state.join("tuna-clouddrive/folders.json")).unwrap();
    assert_eq!(stored, names);
    assert_eq!(
        root.metadata().unwrap().ino(),
        inode,
        "moved back, not copied"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("kept.txt")).unwrap(),
        "kept"
    );
    assert!(!data.join("tuna-clouddrive/a/files").exists());

    let mut child = process.0.take().unwrap();
    child.kill().unwrap();
    let output = child.wait_with_output().unwrap();
    let errors = String::from_utf8(output.stderr).unwrap();
    assert!(
        errors.contains("cannot mount an existing folder"),
        "{errors}"
    );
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
        _hints: std::collections::HashMap<String, zbus::OwnedVariant>,
        _timeout: i32,
    ) -> u32 {
        let _ = self.0.send(format!("{app}|{summary}|{body}"));
        1
    }
}

#[test]
fn a_failed_mount_keeps_the_real_folder() {
    use std::os::unix::fs::MetadataExt;
    // An existing real folder is entered, and a missing one is made.
    for existing in [true, false] {
        let machine = Machine::new();
        let (shown, notifications) = mpsc::channel();
        let _notifier = zbus::block_on(
            connect(&machine.bus.address)
                .name("org.freedesktop.Notifications")
                .serve_at("/org/freedesktop/Notifications", Notifications(shown))
                .build(),
        )
        .unwrap();
        let server = DavServer::with(&[("a.txt", "one")]);
        let goa = machine.goa(&[Account::nextcloud("a", &server)]);
        let base = machine.home.parent().unwrap().to_owned();
        let (state, data) = (base.join("xdg-state"), base.join("xdg-data"));
        let root = machine.home.join("Nextcloud");
        let mut inode = None;
        if existing {
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("kept.txt"), "kept").unwrap();
            inode = Some(root.metadata().unwrap().ino());
            std::fs::create_dir_all(state.join("tuna-clouddrive")).unwrap();
            let names = r#"{"version":1,"folders":{"a":"Nextcloud"}}"#;
            std::fs::write(state.join("tuna-clouddrive/folders.json"), names).unwrap();
        }
        let child = Command::new(env!("CARGO_BIN_EXE_tuna-clouddrive"))
            .arg("--placeholders")
            .env("HOME", &machine.home)
            .env("XDG_STATE_HOME", &state)
            .env("XDG_DATA_HOME", &data)
            .env("DBUS_SESSION_BUS_ADDRESS", &machine.bus.address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus")
            // The mount itself fails.
            .env("FUSERMOUNT_PATH", "/nonexistent/fusermount3")
            .spawn()
            .unwrap();
        let _process = Process(Some(child));
        wait_until("the folder", || {
            let folders = call::<_, Vec<(String, String)>>(&machine.client, "ListFolders", &());
            folders.is_ok_and(|folders| folders.len() == 1)
        });

        // The folder is a real one, and its files are as they were.
        let content = data.join("tuna-clouddrive/a/files");
        assert!(!content.exists() || std::fs::read_dir(content).unwrap().count() == 0);
        if let Some(inode) = inode {
            assert_eq!(root.metadata().unwrap().ino(), inode);
            let kept = std::fs::read_to_string(root.join("kept.txt"));
            assert_eq!(kept.unwrap(), "kept");
        }
        // It says so, once, and names the folder and not the account.
        let told = notifications.recv_timeout(Duration::from_secs(10)).unwrap();
        let (summary, body) = ("Cloud drive folder kept as a normal folder", "“Nextcloud” could not be mounted for online-only files, so it is kept as a normal synced folder. Nothing in it was changed.");
        assert_eq!(told, format!("Cloud Drives|{summary}|{body}"));
        assert!(!told.contains(&server.account_url()));
        // A new try for the same account, after its drive closed, is not told.
        goa.switch_files("a", false);
        machine.wait_for_folders(&[]);
        goa.switch_files("a", true);
        machine.wait_for_folders(&["Nextcloud"]);
        give_it_time();
        assert!(notifications.try_recv().is_err());
        if existing {
            let kept = std::fs::read_to_string(root.join("kept.txt"));
            assert_eq!(kept.unwrap(), "kept");
        }
    }
}

#[test]
fn a_mounted_folder_that_cannot_be_mounted_again_is_told_once() {
    let machine = Machine::new();
    let (shown, notifications) = mpsc::channel();
    let _notifier = zbus::block_on(
        connect(&machine.bus.address)
            .name("org.freedesktop.Notifications")
            .serve_at("/org/freedesktop/Notifications", Notifications(shown))
            .build(),
    )
    .unwrap();
    let server = DavServer::with(&[]);
    let goa = machine.goa(&[Account::nextcloud("a", &server)]);
    let base = machine.home.parent().unwrap().to_owned();
    let (state, data) = (base.join("xdg-state"), base.join("xdg-data"));
    record_mounted(
        &machine.home,
        &state.join("tuna-clouddrive"),
        &data.join("tuna-clouddrive"),
    );
    let child = Command::new(env!("CARGO_BIN_EXE_tuna-clouddrive"))
        .arg("--placeholders")
        .env("HOME", &machine.home)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_DATA_HOME", &data)
        .env("DBUS_SESSION_BUS_ADDRESS", &machine.bus.address)
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .env("FUSERMOUNT_PATH", "/nonexistent/fusermount3")
        .spawn()
        .unwrap();
    let _process = Process(Some(child));
    let told = notifications.recv_timeout(Duration::from_secs(10)).unwrap();
    let (summary, body) = ("Cloud drive folder not opened", "“Nextcloud” could not be mounted for online-only files, so the drive is not opened. Nothing in it was changed.");
    assert_eq!(told, format!("Cloud Drives|{summary}|{body}"));
    // The drive is not opened, and the folder is moved back with its files.
    machine.wait_for_folders(&[]);
    let kept = machine.home.join("Nextcloud/kept.txt");
    wait_until("moved back", || kept.exists());
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "kept");
    goa.switch_files("a", false);
    goa.switch_files("a", true);
    give_it_time();
    assert!(notifications.try_recv().is_err());
}

impl Machine {
    /// Waits until the drive at `folder` lists the file at `path` below it, as
    /// a placeholder, and downloads it by `Pin`.
    fn download(&self, folder: &str, path: &str, content: &str) {
        let (root, file) = (self.root(folder), self.root(&format!("{folder}/{path}")));
        let state = || call::<_, String>(&self.client, "GetState", &(file.as_str(),));
        wait_until(&format!("{path} to be listed"), || {
            state().as_deref() == Ok("online-only")
        });
        call::<_, ()>(&self.client, "Pin", &(file.as_str(),)).unwrap();
        let downloaded = std::fs::read_to_string(&file).unwrap();
        assert_eq!(downloaded, content, "{root}");
    }
}

/// The Microsoft 365 accounts of a service, against the Graph mock and the GOA
/// stand-in. Nothing here has been tried against a real Microsoft account.
#[test]
fn onedrive_account_follows_files_switch() {
    let machine = Machine::new();
    let graph = GraphServer::with(&[("a.txt", "one"), ("docs/b.txt", "two")]);
    graph.accept_tokens_starting_with(goa::TOKEN_BASE);
    let off = Account {
        files_disabled: true,
        ..Account::onedrive("m")
    };
    // Another provider with OAuth2 is no OneDrive, and GOA may give no token.
    let other = Account::oauth2("g", "google");
    let no_token = Account {
        token: None,
        ..Account::onedrive("x")
    };
    let goa = machine.goa(&[off, other, no_token]);
    let _running = machine.run_with_graph(FAST, SHORT, &graph.url());
    give_it_time();
    assert_eq!(machine.folders(), [""; 0]);
    assert!(goa.given().is_empty());

    // Files on: the drive is at ~/OneDrive and lists the mock.
    goa.switch_files("m", true);
    machine.wait_for_folders(&["OneDrive"]);
    machine.download("OneDrive", "a.txt", "one");
    machine.download("OneDrive", "docs/b.txt", "two");
    assert!(goa.given().iter().all(|(id, _)| id == "m"));
    // `ms_graph` is the name GOA's own provider has. The name is taken.
    goa.add(&Account::oauth2("n", "ms_graph"));
    machine.wait_for_folders(&["OneDrive", "OneDrive 2"]);
    let locations: Vec<String> = call(&machine.client, "ListLocations", &()).unwrap();
    assert_eq!(locations, [""; 0]);

    // A local change stays where it is: the drive is read-only.
    machine.write("OneDrive/mine.txt", "mine");
    let mine = machine.root("OneDrive/mine.txt");
    wait_until("the refused upload", || {
        call::<_, String>(&machine.client, "GetState", &(mine.as_str(),)).as_deref() == Ok("error")
    });

    // Files off goes the way of a Nextcloud account: what is unsynced is told,
    // and only a clear yes removes the folder.
    goa.switch_files("m", false);
    machine.wait_for_folders(&["OneDrive 2"]);
    let root = machine.root("OneDrive");
    machine.wait_for_removal_offer(&root);
    let listed = machine.unsynced(&root).unwrap();
    assert_eq!(listed, [format!("{root}/mine.txt")]);
    refused(machine.remove_folder(&root, &[]), "UnsyncedChanged");
    assert_eq!(machine.names("OneDrive"), ["a.txt", "docs", "mine.txt"]);
    assert_eq!(machine.remove_folder(&root, &listed), Ok(()));
    assert!(!Path::new(&root).exists());
    let trashed = machine.trash().0.join("OneDrive/mine.txt");
    assert_eq!(std::fs::read_to_string(trashed).unwrap(), "mine");

    // Nothing was written to the account, and the other one is still there.
    assert_eq!(graph.writes(), [""; 0]);
    assert_eq!(graph.paths(), ["a.txt", "docs/b.txt"]);
    assert_eq!(machine.folders(), ["OneDrive 2"]);
    // An account that is gone goes too.
    goa.remove("n");
    machine.wait_for_folders(&[]);
    assert!(machine.all_stores_are_trusted());
}

/// Every token that GOA gave, and where a sync may have put it.
#[test]
fn onedrive_token_is_not_stored() {
    const CHILD: &str = "TUNA_ONEDRIVE_TOKEN_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // Once more as a process of its own, so that all that it writes to
        // stdout and stderr can be read. The service installs no logger, and
        // writes only fixed texts.
        let name = std::thread::current().name().unwrap().to_owned();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env(CHILD, "1")
            .env("RUST_BACKTRACE", "0")
            .output()
            .unwrap();
        let written = [output.stdout, output.stderr].concat();
        let written = String::from_utf8_lossy(&written);
        assert!(output.status.success(), "{written}");
        assert!(written.contains("1 passed"), "{written}");
        assert!(!written.contains(goa::TOKEN_BASE), "a token was written");
        return;
    }

    let machine = Machine::new();
    let graph = GraphServer::with(&[("a.txt", "one"), ("docs/b.txt", "two")]);
    graph.accept_tokens_starting_with(goa::TOKEN_BASE);
    let goa = machine.goa(&[Account::onedrive("m")]);
    let _running = machine.run_with_graph(FAST, SHORT, &graph.url());
    machine.wait_for_folders(&["OneDrive"]);
    machine.download("OneDrive", "docs/b.txt", "two");
    // Several syncs, each with requests.
    wait_until("more syncs", || graph.requests().len() >= 8);

    // Each request had a token of its own, which GOA gave just before.
    let given: Vec<String> = goa.given().into_iter().map(|(_, token)| token).collect();
    let sent: Vec<String> = graph
        .requests()
        .into_iter()
        .map(|seen| seen.authorization.unwrap())
        .map(|header| header.strip_prefix("Bearer ").unwrap().to_owned())
        .collect();
    assert!(given.len() >= sent.len(), "{} {}", given.len(), sent.len());
    assert!(sent.iter().all(|token| given.contains(token)));
    let mut different = sent.clone();
    different.sort();
    different.dedup();
    assert_eq!(different.len(), sent.len(), "a token was sent twice");
    // What was sent to the download address has none.
    assert!(graph
        .downloads()
        .iter()
        .all(|seen| seen.authorization.is_none()));

    // No token is in the state, data or home folders, or in the Trash.
    let everything = machine.home.parent().unwrap();
    let mut files = 0;
    let mut tokens = given.iter().map(String::as_str).collect::<Vec<_>>();
    tokens.push(goa::TOKEN_BASE);
    visit(everything, &mut |file| {
        files += 1;
        let content = std::fs::read(file).unwrap_or_default();
        let content = String::from_utf8_lossy(&content).into_owned();
        assert!(
            !tokens.iter().any(|token| content.contains(token)),
            "{file:?}"
        );
        let name = file.to_string_lossy();
        assert!(!tokens.iter().any(|token| name.contains(token)), "{file:?}");
    });
    assert!(files > 3, "{files}");
}

/// Calls `found` with each file and folder below `folder`, symlinks not
/// followed.
fn visit(folder: &Path, found: &mut dyn FnMut(&Path)) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        found(&path);
        let is_folder = path.symlink_metadata().unwrap().is_dir();
        if is_folder {
            visit(&path, found);
        }
    }
}
