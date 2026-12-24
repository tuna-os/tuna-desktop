//! `ListRecent` on a private bus (#2940), over the WebDAV test server and, for
//! one test, the stand-in for GOA. It has not been tested against a real
//! Nextcloud.

mod support;

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use support::bus::{call, connect, Bus};
use support::goa::{Account, Goa};
use support::wait_until;
use support::webdav::{entry, multistatus, status, DavServer, COLLECTION};
use tuna_clouddrive::accounts;
use tuna_clouddrive::drive::Drive;
use tuna_clouddrive::service::{self, Folder};
use zbus::Connection;

/// A service whose privacy setting the test sets.
struct Served {
    client: Connection,
    remember: Arc<AtomicBool>,
    roots: Vec<String>,
    service: Connection,
    bus: Bus,
    dir: tempfile::TempDir,
}

impl Served {
    fn new(servers: &[(&str, &DavServer)]) -> Self {
        let bus = Bus::start();
        let dir = tempfile::tempdir().unwrap();
        let mut roots = Vec::new();
        let folders = servers.iter().map(|(name, server)| {
            let root = dir.path().join(name);
            fs::create_dir(&root).unwrap();
            let drive = Drive::new(&root, Arc::new(server.account_engine())).unwrap();
            roots.push(drive.root().to_str().unwrap().to_owned());
            Folder::new(*name, drive)
        });
        let folders = folders.collect();
        let remember = Arc::new(AtomicBool::new(true));
        let setting = remember.clone();
        let setting = Arc::new(move || setting.load(Ordering::SeqCst));
        let builder = service::serve_with_privacy(connect(&bus.address), folders, setting);
        let service = zbus::block_on(builder.build()).unwrap();
        Self {
            client: zbus::block_on(connect(&bus.address).build()).unwrap(),
            remember,
            roots,
            service,
            bus,
            dir,
        }
    }

    /// Path and time of each recent file.
    fn recent(&self) -> Vec<(String, i64)> {
        call(&self.client, "ListRecent", &()).unwrap()
    }

    fn recent_paths(&self) -> Vec<String> {
        self.recent().into_iter().map(|(path, _)| path).collect()
    }
}

#[test]
fn the_newest_files_of_all_drives_are_listed_first_and_nothing_is_downloaded() {
    let first = DavServer::with(&[("b.txt", "1"), ("docs/a.txt", "2")]);
    let second = DavServer::with(&[("x", "1"), ("y", "2"), ("c.txt", "3")]);
    // Written again: now the newest of its drive.
    first.write("b.txt", "3");
    first.write("b.txt", "4");
    let served = Served::new(&[("A", &first), ("B", &second)]);
    let (a, b) = (&served.roots[0], &served.roots[1]);
    let recent = served.recent();
    let paths: Vec<&str> = recent.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths,
        [
            format!("{a}/b.txt"),
            format!("{b}/c.txt"),
            format!("{a}/docs/a.txt"),
            format!("{b}/y"),
            format!("{b}/x"),
        ]
    );
    // 14 November 2023, 22:13:04, in Unix seconds.
    assert_eq!(recent[0].1, 1_699_999_984);
    for request in first.requests().iter().chain(&second.requests()) {
        assert!(
            request.starts_with("SEARCH") || request.starts_with("PROPFIND"),
            "{request}"
        );
    }
    assert!(!std::path::Path::new(&recent[0].0).exists());
}

#[test]
fn each_drive_gives_twenty_recent_files_at_most() {
    let names: Vec<String> = (10..35).map(|i| format!("note{i}.txt")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "x")).collect();
    let server = DavServer::with(&files);
    let served = Served::new(&[("A", &server)]);
    let expected: Vec<String> = (15..35)
        .rev()
        .map(|i| format!("{}/note{i}.txt", served.roots[0]))
        .collect();
    assert_eq!(served.recent_paths(), expected);
}

/// Also what a server sends out of order, beyond the limit or without a time.
#[test]
fn recent_files_outside_the_drive_are_dropped_and_the_rest_are_sorted() {
    let server = DavServer::with(&[]);
    server.answer(|request| {
        if request.method != "SEARCH" {
            return None;
        }
        let file = |name: &str, second: u32| {
            let properties = format!(
                "<d:resourcetype/><d:getlastmodified>Tue, 14 Nov 2023 22:13:{second:02} GMT\
                 </d:getlastmodified>"
            );
            entry(&format!("{COLLECTION}/{name}"), &properties)
        };
        let entries = [
            file("old", 1),
            file("%2E%2E/up", 9),
            file("a%2Fslash", 9),
            file("line%0Abreak", 9),
            entry(&format!("{COLLECTION}/untimed"), "<d:resourcetype/>"),
            file("new", 2),
        ];
        Some(multistatus(&entries.concat()))
    });
    let served = Served::new(&[("A", &server)]);
    let root = &served.roots[0];
    assert_eq!(
        served.recent_paths(),
        [format!("{root}/new"), format!("{root}/old")]
    );
}

#[test]
fn a_failing_drive_does_not_hide_the_recent_files_of_another() {
    let failing = DavServer::with(&[]);
    failing.answer(|_| Some(status("500 Internal Server Error")));
    let fine = DavServer::with(&[("plan.md", "x")]);
    let served = Served::new(&[("Failing", &failing), ("Fine", &fine)]);
    assert_eq!(
        served.recent_paths(),
        [format!("{}/plan.md", served.roots[1])]
    );
}

#[test]
fn no_recent_files_are_asked_for_while_recent_files_are_not_remembered() {
    let server = DavServer::with(&[("plan.txt", "x")]);
    let served = Served::new(&[("A", &server)]);
    served.remember.store(false, Ordering::SeqCst);
    assert_eq!(served.recent_paths(), [""; 0]);
    assert_eq!(server.requests(), [""; 0]);
    // Asked each time.
    served.remember.store(true, Ordering::SeqCst);
    assert_eq!(served.recent_paths().len(), 1);
}

#[test]
fn an_account_with_files_off_is_not_asked_for_recent_files() {
    let on = DavServer::with(&[("plan.txt", "x")]);
    let off = DavServer::with(&[("plan.md", "x")]);
    let served = Served::new(&[]);
    let accounts = [
        Account::nextcloud("account_1", &on),
        Account::nextcloud("account_2", &off),
    ];
    let goa = Goa::start(&served.bus.address, &accounts);
    goa.switch_files("account_2", false);
    let (home, state) = (
        served.dir.path().join("home"),
        served.dir.path().join("state"),
    );
    fs::create_dir(&home).unwrap();
    fs::create_dir(&state).unwrap();
    let settle = Duration::from_millis(20);
    let following = accounts::follow(&served.service, &home, &state, settle);
    let _following = zbus::block_on(following).unwrap();
    let folders = || {
        let folders = call::<_, Vec<(String, String)>>(&served.client, "ListFolders", &());
        folders.unwrap().len()
    };
    wait_until("the folder", || folders() == 1);

    assert_eq!(served.recent_paths().len(), 1);
    assert_eq!(off.requests(), [""; 0]);

    goa.switch_files("account_1", false);
    wait_until("no folder", || folders() == 0);
    let before = on.requests();
    assert_eq!(served.recent_paths(), [""; 0]);
    assert_eq!(on.requests(), before);
    assert_eq!(off.requests(), [""; 0]);
}
