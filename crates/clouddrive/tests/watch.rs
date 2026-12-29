//! The file watch, which brings the next sync forward after a local change
//! (G-CLOUDDRIVE-WATCH): the service on a private bus over the mock remote,
//! with a timer that is an hour away.

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_lite::{future, StreamExt};
use support::bus::{call, connect, Bus};
use support::{wait_until, MockRemote, ONCE};
use tuna_clouddrive::drive::Drive;
use tuna_clouddrive::schedule::Schedule;
use tuna_clouddrive::service::{self, Folder, Syncing};
use zbus::Connection;

/// Watched, with a quiet period that a test need not wait long for.
const WATCHED: Schedule = Schedule {
    quiet: Duration::from_millis(50),
    ..ONCE
};

struct Session {
    remote: Arc<MockRemote>,
    client: Connection,
    server: Connection,
    dir: tempfile::TempDir,
    _bus: Bus,
}

impl Session {
    fn start(files: &[(&str, &str)]) -> Self {
        Self::start_in(files, "root")
    }

    /// A drive whose files are in the folder `content`, apart from its public
    /// root unless that is its name too.
    fn start_in(files: &[(&str, &str)], content: &str) -> Self {
        Self::start_over(files, content, &[])
    }

    /// As `start_in`, with `local` files in the folder before the drive opens
    /// it for the first time, so that it holds them.
    fn start_over(files: &[(&str, &str)], content: &str, local: &[(&str, &str)]) -> Self {
        let bus = Bus::start();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let content = dir.path().join(content);
        std::fs::create_dir_all(&content).unwrap();
        for (name, text) in local {
            std::fs::write(content.join(name), text).unwrap();
        }
        let remote = MockRemote::with(files);
        let store = dir.path().join("store.json");
        let drive =
            Drive::with_content_folder(&root, &content, remote.clone(), &store, "mock").unwrap();
        drive.refresh(&|_| {}).unwrap();
        let folders = vec![Folder::new("Mock Drive", drive)];
        let server = service::serve(connect(&bus.address), folders);
        Self {
            remote,
            client: zbus::block_on(connect(&bus.address).build()).unwrap(),
            server: zbus::block_on(server.build()).unwrap(),
            dir,
            _bus: bus,
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("root").canonicalize().unwrap()
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.root().join(name), content).unwrap();
    }

    /// Starts syncing and returns once the first sync, which comes after the
    /// watch is set up, has uploaded its file.
    fn start_syncing(&self, schedule: Schedule) -> Syncing {
        self.write("first.txt", "first");
        let syncing = zbus::block_on(service::start_syncing(&self.server, schedule)).unwrap();
        self.wait_for_upload("first.txt", "first");
        syncing
    }

    fn wait_for_upload(&self, name: &str, content: &str) {
        wait_until(name, || self.remote.read(name).as_deref() == Some(content));
    }

    /// The held files that the service lists, as paths.
    fn held(&self) -> Vec<String> {
        let root = self.root();
        call(&self.client, "ListHeld", &(root.to_str().unwrap(),)).unwrap()
    }

    fn set_paused(&self, paused: bool) {
        call::<_, ()>(&self.client, "SetPaused", &(paused,)).unwrap();
    }

    fn status(&self) -> (String, u32) {
        call(&self.client, "GetStatus", &()).unwrap()
    }

    fn state(&self, name: &str) -> String {
        let path = self.root().join(name);
        call(&self.client, "GetState", &(path.to_str().unwrap(),)).unwrap()
    }

    /// The listings, of one per sync of a flat drive, after a time in which
    /// the watch would have started more.
    fn settled_listings(&self) -> usize {
        std::thread::sleep(Duration::from_secs(1));
        self.remote.listings()
    }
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
fn a_saved_file_is_uploaded_long_before_the_timer() {
    let session = Session::start(&[]);
    let _syncing = session.start_syncing(WATCHED);
    for content in ["one", "two"] {
        session.write("a.txt", content);
        session.wait_for_upload("a.txt", content);
    }
    // Saved as many apps do: written elsewhere and moved in.
    let outside = session.dir.path().join("new");
    std::fs::write(&outside, "three").unwrap();
    std::fs::rename(outside, session.root().join("a.txt")).unwrap();
    session.wait_for_upload("a.txt", "three");
}

/// A sync that takes long used to keep the watch from starting the next for
/// twenty times as long, while the status said that all was up to date.
#[test]
fn a_save_after_a_long_sync_is_uploaded_within_seconds() {
    let session = Session::start(&[]);
    session.remote.set_list_delay(Duration::from_millis(400));
    let schedule = Schedule {
        quiet: Duration::from_millis(200),
        ..WATCHED
    };
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.tuna.CloudDrive1")
        .member("StatusChanged")
        .build()
        .unwrap();
    let stream = zbus::MessageStream::for_match_rule(rule, &session.client, None);
    let mut stream = zbus::block_on(stream).unwrap();
    let _syncing = session.start_syncing(schedule);
    wait_until("the first status", || {
        status_signals(&mut stream)
            .iter()
            .any(|status| status.0 == "up-to-date")
    });
    let started = Instant::now();
    session.write("a.txt", "one");
    wait_until("the save in the status", || {
        session.status() == ("syncing".to_owned(), 1)
    });
    assert_eq!(session.state("a.txt"), "syncing");
    session.wait_for_upload("a.txt", "one");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    wait_until("the status after the save", || {
        session.status() == ("up-to-date".to_owned(), 0)
    });
    assert_eq!(
        status_signals(&mut stream),
        [("syncing".to_owned(), 1), ("up-to-date".to_owned(), 0)]
    );
}

/// A save of a file that is held uploads nothing, so only a sync of the drive
/// can list it.
#[test]
fn a_file_saved_while_local_files_are_held_is_listed_as_held_at_once() {
    let session = Session::start_over(&[], "root", &[("old.txt", "another account's")]);
    let _syncing = zbus::block_on(service::start_syncing(&session.server, WATCHED)).unwrap();
    let root = session.root();
    let path = |name: &str| format!("{}/{name}", root.display());
    wait_until("the first sync", || session.held() == [path("old.txt")]);
    let started = Instant::now();
    session.write("new.txt", "new");
    wait_until("the new held file", || {
        session.held() == [path("new.txt"), path("old.txt")]
    });
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(session.remote.paths().is_empty());
}

#[test]
fn files_in_new_and_moved_in_folders_are_uploaded() {
    let session = Session::start(&[]);
    let _syncing = session.start_syncing(WATCHED);
    std::fs::create_dir_all(session.root().join("new/deeper")).unwrap();
    session.write("new/deeper/a.txt", "one");
    session.wait_for_upload("new/deeper/a.txt", "one");
    // Watched from then on.
    session.write("new/deeper/b.txt", "two");
    session.wait_for_upload("new/deeper/b.txt", "two");

    let outside = session.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("c.txt"), "three").unwrap();
    std::fs::rename(outside, session.root().join("moved")).unwrap();
    session.wait_for_upload("moved/c.txt", "three");
}

#[test]
fn a_change_does_not_end_a_pause() {
    let session = Session::start(&[]);
    let _syncing = session.start_syncing(WATCHED);
    session.set_paused(true);
    let before = session.settled_listings();
    session.write("a.txt", "one");
    wait_until("the paused status with a save", || {
        session.status() == ("paused".to_owned(), 1)
    });
    assert_eq!(session.settled_listings(), before);
    session.set_paused(false);
    session.wait_for_upload("a.txt", "one");
}

#[test]
fn a_change_does_not_shorten_the_wait_after_a_failed_sync() {
    let session = Session::start(&[]);
    session.remote.set_failure(Some("wrong password"));
    let _syncing = zbus::block_on(service::start_syncing(&session.server, WATCHED)).unwrap();
    wait_until("the first sync", || session.remote.listings() > 1);
    let before = session.settled_listings();
    session.write("a.txt", "one");
    assert_eq!(session.settled_listings(), before);
}

#[test]
fn what_a_sync_writes_itself_starts_no_further_sync() {
    let session = Session::start(&[("a.txt", "one"), ("page", "")]);
    call::<_, ()>(
        &session.client,
        "Pin",
        &(session.root().join("a.txt").to_str().unwrap(),),
    )
    .unwrap();
    session.remote.write("a.txt", "two");
    session.remote.set_web_only("page");
    let before = session.remote.listings();
    // Downloads `a.txt` and places a stand-in.
    let _syncing = session.start_syncing(WATCHED);
    assert_eq!(session.settled_listings() - before, 1);
    assert!(session.root().join("page.tuna-web").exists());
}

#[test]
fn what_is_left_out_of_a_sync_or_deleted_starts_none() {
    let session = Session::start(&[]);
    let _syncing = session.start_syncing(WATCHED);
    let before = session.settled_listings();
    session.write(".tuna-clouddrive-x.tmp", "one");
    session.write(".goutputstream-x", "one");
    session.write(".xdp-a.txt-Ab12Cd", "one");
    std::os::unix::fs::symlink("first.txt", session.root().join("link")).unwrap();
    std::fs::remove_file(session.root().join("first.txt")).unwrap();
    assert_eq!(session.settled_listings(), before);
}

#[test]
fn the_content_folder_is_watched_and_not_the_public_root() {
    let session = Session::start_in(&[], "content");
    let content = session.dir.path().join("content").canonicalize().unwrap();
    std::fs::write(content.join("first.txt"), "first").unwrap();
    let syncing = zbus::block_on(service::start_syncing(&session.server, WATCHED)).unwrap();
    session.wait_for_upload("first.txt", "first");
    assert!(watched(&content) && !watched(&session.root()));
    std::fs::write(content.join("a.txt"), "one").unwrap();
    session.wait_for_upload("a.txt", "one");
    drop(syncing);
}

/// Whether this process has an inotify watch on `folder`.
fn watched(folder: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let inode = format!(" ino:{:x} ", std::fs::metadata(folder).unwrap().ino());
    std::fs::read_dir("/proc/self/fdinfo")
        .unwrap()
        .filter_map(|entry| std::fs::read_to_string(entry.unwrap().path()).ok())
        .any(|info| {
            info.lines()
                .any(|line| line.starts_with("inotify ") && line.contains(&inode))
        })
}

#[test]
fn the_watches_are_released_when_syncing_ends() {
    let session = Session::start(&[]);
    std::fs::create_dir(session.root().join("sub")).unwrap();
    let (root, sub) = (session.root(), session.root().join("sub"));
    let syncing = session.start_syncing(WATCHED);
    assert!(watched(&root) && watched(&sub));
    let started = Instant::now();
    drop(syncing);
    wait_until("released", || !watched(&root) && !watched(&sub));
    assert!(started.elapsed() < Duration::from_secs(10));
}
