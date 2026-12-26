//! The WebDAV engine under a drive, against the server in `support/webdav.rs`.
//! Against a real Nextcloud the engine is run only for share changes, by
//! `nextcloud.rs`.

mod support;

use std::cell::RefCell;
use std::fs;
use std::io;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use support::webdav::{
    dav_root, entry, file_entry, multistatus, ocs, respond, status, DavServer, ACCOUNT_COLLECTION,
    COLLECTION, DAV_ROOT, PASSWORD, SHAREES, SHARES, USER, VERSIONS,
};
use tuna_clouddrive::drive::{Drive, DriveError, Event, ItemState, SyncReport};
use tuna_clouddrive::engine::{
    Access, Engine, EngineError, ItemKind, Revision, Share, ShareById, ShareKind, ShareState,
    Version,
};
use tuna_clouddrive::webdav::WebDav;

struct Fixture {
    dir: tempfile::TempDir,
    server: DavServer,
    drive: Drive,
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("root")).unwrap();
        let server = DavServer::with(files);
        let drive = Drive::new(&dir.path().join("root"), Arc::new(server.engine())).unwrap();
        drive.refresh(&|_| {}).unwrap();
        Self { dir, server, drive }
    }

    fn pinned(path: &str, content: &str) -> Self {
        let fixture = Self::new(&[(path, content)]);
        fixture.drive.pin(path, &|_| {}).unwrap();
        fixture
    }

    fn write(&self, path: &str, content: &str) {
        let file = self.drive.root().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.drive.root().join(path)).unwrap()
    }

    /// The names in the drive's top folder, sorted.
    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.drive.root()).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn sync(&self) -> SyncReport {
        self.drive.sync(&|_| {}).unwrap()
    }

    /// Syncs without a failure and returns the conflict copies it made.
    fn sync_cleanly(&self) -> Vec<String> {
        let copies = RefCell::new(Vec::new());
        let report = self
            .drive
            .sync(&|event| {
                if let Event::Conflict { copy, .. } = event {
                    copies.borrow_mut().push(copy);
                }
            })
            .unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        copies.into_inner()
    }

    fn assert_synced(&self, path: &str) {
        assert_eq!(self.drive.state(path).unwrap(), ItemState::Synced, "{path}");
    }
}

fn upload(
    engine: &WebDav,
    path: &str,
    content: &str,
    replaces: Option<&Revision>,
) -> Result<Revision, EngineError> {
    engine.upload(
        path,
        &mut content.as_bytes(),
        content.len() as u64,
        replaces,
    )
}

#[test]
fn a_webdav_drive_lists_downloads_and_uploads() {
    let f = Fixture::new(&[("docs/a.txt", "one"), ("b.txt", "two")]);
    for path in ["docs/a.txt", "b.txt"] {
        assert_eq!(f.drive.state(path).unwrap(), ItemState::OnlineOnly);
    }
    f.drive.pin("docs/a.txt", &|_| {}).unwrap();
    assert_eq!(f.read("docs/a.txt"), "one");

    f.write("docs/a.txt", "edited");
    f.write("new/deep/er/c.txt", "mine");
    f.write("empty.txt", "");
    assert_eq!(f.sync_cleanly(), [""; 0]);
    assert_eq!(f.server.read("docs/a.txt").unwrap(), "edited");
    assert_eq!(f.server.read("new/deep/er/c.txt").unwrap(), "mine");
    assert_eq!(f.server.read("empty.txt").unwrap(), "");
    for path in ["docs/a.txt", "new/deep/er/c.txt", "empty.txt"] {
        f.assert_synced(path);
    }

    // Nothing is sent twice, and the other way works too.
    let puts = || {
        let all = f.server.requests();
        all.iter().filter(|line| line.starts_with("PUT")).count()
    };
    let before = puts();
    f.server.write("docs/a.txt", "theirs");
    assert_eq!(f.sync_cleanly(), [""; 0]);
    assert_eq!(f.read("docs/a.txt"), "theirs");
    assert_eq!(puts(), before);
    f.server.each_request(|request| {
        assert_eq!(request.header("accept-encoding"), Some("identity"));
        assert_eq!(request.header("transfer-encoding"), None);
    });
}

#[test]
fn a_held_download_stalls_no_other_request() {
    let server = DavServer::with(&[("slow.txt", "the slow one"), ("quick.txt", "the quick one")]);
    let held_for = Duration::from_secs(20);
    server.hold_gets("slow.txt", held_for);
    let engine = Arc::new(server.engine());
    let slow = {
        let engine = Arc::clone(&engine);
        std::thread::spawn(move || {
            let mut got = Vec::new();
            engine.fetch("slow.txt", &mut got).unwrap();
            got
        })
    };
    let until = Instant::now() + Duration::from_secs(10);
    while server.waiting_gets("slow.txt") == 0 {
        assert!(Instant::now() < until, "the download never arrived");
        std::thread::sleep(Duration::from_millis(5));
    }

    // Another file and a listing answer while the download waits.
    let started = Instant::now();
    let mut quick = Vec::new();
    engine.fetch("quick.txt", &mut quick).unwrap();
    assert_eq!(quick, b"the quick one");
    assert!(engine.list("").is_ok());
    assert!(
        started.elapsed() < held_for / 4,
        "another request waited {:?}",
        started.elapsed()
    );
    assert!(!slow.is_finished());
    assert_eq!(server.waiting_gets("slow.txt"), 1);

    // The held one is then answered with its content, and a later one at once.
    server.release_gets("slow.txt");
    assert_eq!(slow.join().unwrap(), b"the slow one");
    assert_eq!(server.waiting_gets("slow.txt"), 0);
    let mut again = Vec::new();
    engine.fetch("slow.txt", &mut again).unwrap();
    assert_eq!(again, b"the slow one");
}

#[test]
fn a_server_that_hangs_up_answers_that_request_and_takes_no_later_one() {
    let server = DavServer::with(&[("a.txt", "one")]);
    let hang_up = server.hang_up();
    server.answer(move |request| {
        if request.method == "GET" {
            hang_up();
        }
        None
    });
    let engine = server.engine();
    let mut got = Vec::new();
    engine.fetch("a.txt", &mut got).unwrap();
    assert_eq!(got, b"one");
    let result = engine.fetch("a.txt", &mut Vec::new());
    assert!(matches!(result, Err(EngineError::Offline)), "{result:?}");
}

#[test]
fn a_held_download_is_answered_when_the_limit_ends() {
    let server = DavServer::with(&[("slow.txt", "the slow one")]);
    server.hold_gets("slow.txt", Duration::from_millis(300));
    let started = Instant::now();
    let mut got = Vec::new();
    server.engine().fetch("slow.txt", &mut got).unwrap();
    assert_eq!(got, b"the slow one");
    assert!(started.elapsed() >= Duration::from_millis(300));
}

#[test]
fn a_large_file_survives_the_round_trip() {
    let content = "0123456789abcdef".repeat(64 * 1024);
    let f = Fixture::pinned("a.bin", &content);
    assert!(f.read("a.bin") == content);
    let longer = format!("{content}and more");
    f.write("a.bin", &longer);
    f.sync_cleanly();
    assert!(f.server.read("a.bin").unwrap() == longer);
}

#[test]
fn a_stale_webdav_upload_is_refused_and_both_versions_are_kept() {
    let f = Fixture::pinned("a.txt", "one");
    f.write("a.txt", "mine");
    // After the drive saw "one" on the server.
    f.server.write_before_next("PUT", "a.txt", "theirs");
    assert_eq!(f.sync_cleanly(), ["a (conflicted copy).txt"]);
    assert_eq!(f.server.read("a.txt").unwrap(), "theirs");
    assert_eq!(f.read("a.txt"), "theirs");
    assert_eq!(f.read("a (conflicted copy).txt"), "mine");
}

#[test]
fn a_file_created_on_the_webdav_server_meanwhile_is_not_overwritten() {
    let f = Fixture::new(&[]);
    f.write("new/a.txt", "mine");
    f.server.write_before_next("PUT", "new/a.txt", "theirs");
    assert_eq!(f.sync_cleanly(), ["new/a (conflicted copy).txt"]);
    assert_eq!(f.server.read("new/a.txt").unwrap(), "theirs");
    assert_eq!(f.read("new/a.txt"), "theirs");
    assert_eq!(f.read("new/a (conflicted copy).txt"), "mine");
}

#[test]
fn names_with_special_characters_survive_webdav() {
    let names = [
        "with space.txt",
        "100%.txt",
        "%41.txt",
        "a#b.txt",
        "a?b=c.txt",
        "a+b&c;d.txt",
        "<x>\"'.txt",
        "żółw 🐢.txt",
    ];
    let remote: Vec<_> = names.iter().map(|name| format!("där? #1/{name}")).collect();
    let files: Vec<_> = remote.iter().map(|path| (path.as_str(), "one")).collect();
    let f = Fixture::new(&files);
    for (path, _) in &files {
        f.drive.pin(path, &|_| {}).unwrap();
        assert_eq!(f.read(path), "one");
        f.write(path, "edited");
    }
    for name in names {
        f.write(&format!("neu %20/{name}"), "new");
    }
    assert_eq!(f.sync_cleanly(), [""; 0]);
    for name in names {
        let edited = f.server.read(&format!("där? #1/{name}"));
        assert_eq!(edited.as_deref(), Some("edited"), "{name}");
        let new = f.server.read(&format!("neu %20/{name}"));
        assert_eq!(new.as_deref(), Some("new"), "{name}");
    }
    assert_eq!(f.server.paths().len(), 2 * names.len());
}

#[test]
fn a_hostile_webdav_href_writes_nothing_outside_the_drive() {
    let f = Fixture::pinned("a.txt", "one");
    // Names that the drive rejects.
    let below = |name: &str| file_entry(&format!("{COLLECTION}/{name}"));
    let hostile = ["%2e%2e%2fup", "..", "%2E%2E", "x%2Fy", "nul%00"].map(below);
    f.server.set_extra_entries(&hostile.concat());
    let report = f.sync();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let rejected = ["../up", "..", "..", "x/y", "nul\0"];
    assert_eq!(report.rejected, rejected);

    // Items that are not in the folder: the listing cannot be trusted.
    for href in [
        "/cloud/remote.php/dav/files/bob/b.txt",
        "/etc/passwd",
        &format!("{COLLECTION}/../up"),
        &format!("{COLLECTION}/deeper/b.txt"),
        &format!("http://elsewhere.example{COLLECTION}/b.txt"),
        &format!("//elsewhere.example{COLLECTION}/b.txt"),
        "b.txt",
        &format!("{COLLECTION}/b.txt?c"),
    ] {
        f.server.set_extra_entries(&file_entry(href));
        let result = f.drive.sync(&|_| {});
        assert!(
            matches!(result, Err(DriveError::Engine(EngineError::Other(_)))),
            "{href}: {result:?}"
        );
    }
    assert_eq!(f.names(), ["a.txt"]);
    assert_eq!(fs::read_dir(f.dir.path()).unwrap().count(), 1);
}

#[test]
fn a_webdav_href_may_be_a_whole_address() {
    let server = DavServer::with(&[]);
    // As behind a reverse proxy: another scheme and port. No request goes there.
    let base = format!("https://127.0.0.1:1{COLLECTION}");
    let folder = entry(
        &format!("{base}/"),
        "<d:resourcetype><d:collection/></d:resourcetype>",
    );
    let file = file_entry(&format!("{base}/a%20b.txt"));
    server.answer(move |_| Some(multistatus(&format!("{folder}{file}"))));
    let items = server.engine().list("").unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].name, "a b.txt");
    assert_eq!(items[0].kind, ItemKind::File(Revision::new("\"x\"")));
}

#[test]
fn a_malformed_webdav_listing_fails() {
    let server = DavServer::with(&[]);
    let engine = server.engine();
    let folder = entry(
        &format!("{COLLECTION}/"),
        "<d:resourcetype><d:collection/></d:resourcetype>",
    );
    let with = |entries: &str| multistatus(&format!("{folder}{entries}"));
    let a = format!("{COLLECTION}/a.txt");
    server.answer({
        let answer = with(&file_entry(&a));
        move |_| Some(answer.clone())
    });
    assert_eq!(engine.list("").unwrap().len(), 1);

    let dtd = "<!DOCTYPE d [<!ENTITY e \"x\">]><d:multistatus xmlns:d=\"DAV:\"/>";
    let huge = "x".repeat(64 * 1024 * 1024 + 1);
    let cases = [
        ("not XML", respond("207 Multi-Status", "", "<d:multistatus")),
        ("a DTD", respond("207 Multi-Status", "", dtd)),
        ("too large", respond("207 Multi-Status", "", &huge)),
        ("not a listing", respond("200 OK", "", "<html/>")),
        ("no folder", multistatus(&file_entry(&a))),
        ("not UTF-8", with(&file_entry(&format!("{COLLECTION}/%ff")))),
        ("no ETag", with(&entry(&a, "<d:resourcetype/>"))),
        ("no kind", with(&entry(&a, "<d:getetag>\"x\"</d:getetag>"))),
        (
            "an empty ETag",
            with(&entry(&a, "<d:resourcetype/><d:getetag>\"\"</d:getetag>")),
        ),
        (
            "a failed item",
            with(&file_entry(&a).replace("200 OK", "403 Forbidden")),
        ),
    ];
    for (case, answer) in cases {
        server.answer(move |_| Some(answer.clone()));
        let result = engine.list("");
        assert!(
            matches!(result, Err(EngineError::Other(_))),
            "{case}: {result:?}"
        );
    }
}

#[test]
fn a_webdav_redirect_is_not_followed() {
    let f = Fixture::pinned("a.txt", "one");
    let elsewhere = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = format!("http://{}/", elsewhere.local_addr().unwrap());
    let visits = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&visits);
    std::thread::spawn(move || {
        // Hangs up at once, so that a followed redirect fails the test quickly.
        for _visit in elsewhere.incoming() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    f.write("a.txt", "mine");
    for code in ["301 Moved", "302 Found", "307 Temporary", "308 Permanent"] {
        let answer = respond(code, &format!("Location: {target}\r\n"), "");
        f.server.answer(move |_| Some(answer.clone()));
        let engine = f.server.engine();
        let revision = Revision::new("\"v1\"");
        let refused = |result: Result<(), EngineError>| {
            assert!(matches!(result, Err(EngineError::Other(_))), "{result:?}");
        };
        refused(engine.list("").map(drop));
        refused(engine.revision("a.txt").map(drop));
        refused(engine.fetch("a.txt", &mut Vec::new()).map(drop));
        refused(upload(&engine, "a.txt", "mine", Some(&revision)).map(drop));
        refused(engine.delete("a.txt", &revision));
    }
    assert_eq!(visits.load(Ordering::SeqCst), 0);
    assert_eq!(f.read("a.txt"), "mine");
}

#[test]
fn a_truncated_webdav_download_leaves_the_local_file_unchanged() {
    let f = Fixture::pinned("a.txt", "one");
    f.server.write("a.txt", "the new content");
    let headers = "HTTP/1.1 200 OK\r\nConnection: close\r\nETag: \"v2\"\r\n";
    for answer in [
        format!("{headers}Content-Length: 15\r\n\r\nthe new"),
        format!("{headers}Transfer-Encoding: chunked\r\n\r\n7\r\nthe new\r\n"),
        // Without a length nobody can tell.
        format!("{headers}\r\nthe new"),
    ] {
        f.server
            .answer(move |r| (r.method == "GET").then(|| answer.clone().into_bytes()));
        assert_eq!(f.sync().failed.len(), 1);
        assert_eq!(f.read("a.txt"), "one");
        assert_eq!(f.names(), ["a.txt"]);
    }
    f.server.answer_normally();
    assert_eq!(f.sync_cleanly(), [""; 0]);
    assert_eq!(f.read("a.txt"), "the new content");
}

#[test]
fn a_webdav_upload_without_an_etag_in_the_answer_is_settled_by_the_next_sync() {
    let f = Fixture::pinned("a.txt", "one");
    f.write("a.txt", "mine");
    f.write("b.txt", "new");
    // The server stores the file, and a proxy drops the header.
    f.server.drop_upload_etags(true);
    let before = f.server.requests().len();
    let report = f.sync();
    assert_eq!(report.failed.len(), 2, "{:?}", report.failed);
    for (path, content) in [("a.txt", "mine"), ("b.txt", "new")] {
        assert_eq!(f.server.read(path).unwrap(), content);
        assert_eq!(f.read(path), content);
    }
    // It was not asked for either: that could be another version.
    let requests = f.server.requests().split_off(before);
    let last = requests.last().unwrap();
    assert!(last.starts_with("PUT"), "{requests:?}");

    assert_eq!(f.sync_cleanly(), [""; 0]);
    for path in ["a.txt", "b.txt"] {
        f.assert_synced(path);
    }
    assert_eq!(f.names(), ["a.txt", "b.txt"]);
}

#[test]
fn a_weak_webdav_etag_is_refused() {
    let f = Fixture::pinned("a.txt", "one");
    f.write("a.txt", "mine");
    f.server.set_weak_etags(true);
    let engine = f.server.engine();
    let refused = |result: Result<(), EngineError>| {
        assert!(matches!(result, Err(EngineError::Other(_))), "{result:?}");
    };
    refused(engine.list("").map(drop));
    refused(engine.revision("a.txt").map(drop));
    let mut content = Vec::new();
    refused(engine.fetch("a.txt", &mut content).map(drop));
    assert_eq!(content, b"");
    // Neither is a condition that would match more than one version.
    let sent = f.server.requests().len();
    for revision in ["*", "W/\"v1\"", "\"v1\", \"v2\"", "v1", "\"\""] {
        let revision = Revision::new(revision);
        refused(upload(&engine, "a.txt", "mine", Some(&revision)).map(drop));
        refused(engine.delete("a.txt", &revision));
    }
    assert_eq!(f.server.requests().len(), sent);
    assert!(f.drive.sync(&|_| {}).is_err());
    assert_eq!(f.read("a.txt"), "mine");
    assert_eq!(f.server.read("a.txt").unwrap(), "one");
}

#[test]
fn a_webdav_error_status_removes_no_local_file() {
    let f = Fixture::pinned("a.txt", "one");
    let engine = f.server.engine();
    for (line, offline) in [
        ("401 Unauthorized", false),
        ("403 Forbidden", false),
        ("423 Locked", false),
        ("500 Internal Server Error", false),
        ("507 Insufficient Storage", false),
        ("502 Bad Gateway", true),
        ("503 Service Unavailable", true),
        ("504 Gateway Timeout", true),
    ] {
        f.server.answer(move |_| Some(status(line)));
        let revision = Revision::new("\"v1\"");
        let results = [
            engine.list("").map(drop),
            engine.revision("a.txt").map(drop),
            engine.fetch("a.txt", &mut Vec::new()).map(drop),
            upload(&engine, "a.txt", "x", Some(&revision)).map(drop),
            upload(&engine, "x/new.txt", "x", None).map(drop),
            engine.delete("a.txt", &revision),
            engine.web_url("a.txt").map(drop),
            engine.versions("a.txt").map(drop),
        ];
        for result in results {
            let expected = match &result {
                Err(EngineError::Offline) => offline,
                Err(EngineError::Other(_)) => !offline,
                _ => false,
            };
            assert!(expected, "{line}: {result:?}");
        }
        assert!(f.drive.sync(&|_| {}).is_err());
        assert!(f.drive.pin("a.txt", &|_| {}).is_err());
        assert_eq!(f.read("a.txt"), "one");
    }

    // The server's own check, not a canned answer.
    let wrong = WebDav::new(&f.server.url(), USER, "wrong").unwrap();
    assert!(matches!(wrong.list(""), Err(EngineError::Other(_))));
}

#[test]
fn an_unreachable_webdav_server_is_offline_and_a_tls_failure_is_not() {
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = closed.local_addr().unwrap();
    drop(closed);
    let engine = WebDav::new(&format!("http://{address}/dav"), USER, PASSWORD).unwrap();
    assert!(matches!(engine.list(""), Err(EngineError::Offline)));

    // Something other than TLS answers.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        use io::{Read, Write};
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]);
        stream
            .write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
            .unwrap();
        // Until the client hangs up, so that it can read the answer.
        let _ = stream.read_to_end(&mut Vec::new());
    });
    let engine = WebDav::new(&format!("https://{address}/dav"), USER, PASSWORD).unwrap();
    let result = engine.list("");
    assert!(matches!(result, Err(EngineError::Other(_))), "{result:?}");
    server.join().unwrap();
}

#[test]
fn a_webdav_folder_is_not_a_file() {
    let server = DavServer::with(&[("docs/a.txt", "one")]);
    let engine = server.engine();
    let mut content = Vec::new();
    let revision = Revision::new("\"v1\"");
    for path in ["docs", "missing", "docs/missing"] {
        let not_found = |result: Result<(), EngineError>| {
            assert!(
                matches!(result, Err(EngineError::NotFound)),
                "{path}: {result:?}"
            );
        };
        not_found(engine.revision(path).map(drop));
        not_found(engine.fetch(path, &mut content).map(drop));
        not_found(engine.web_url(path).map(drop));
        not_found(engine.versions(path).map(drop));
        not_found(engine.delete(path, &revision));
    }
    assert_eq!(content, b"");
    assert!(matches!(engine.list("missing"), Err(EngineError::NotFound)));
    assert!(matches!(
        engine.list("docs/a.txt"),
        Err(EngineError::NotFound)
    ));

    let stale = engine.delete("docs/a.txt", &Revision::new("\"v0\""));
    assert!(matches!(stale, Err(EngineError::RevisionMismatch)));
    assert_eq!(server.paths(), ["docs/a.txt"]);
    let current = engine.revision("docs/a.txt").unwrap();
    engine.delete("docs/a.txt", &current).unwrap();
    assert_eq!(server.paths(), [""; 0]);
}

#[test]
fn a_webdav_upload_sends_exactly_the_given_size() {
    let server = DavServer::with(&[]);
    let engine = server.engine();
    // The file grew: only what was promised is sent.
    engine.upload("a.txt", &mut &b"12345"[..], 3, None).unwrap();
    assert_eq!(server.read("a.txt").unwrap(), "123");
    // It shrank: nothing is stored.
    let short = engine.upload("b.txt", &mut &b"12"[..], 3, None);
    assert!(matches!(short, Err(EngineError::Local(_))), "{short:?}");
    assert_eq!(server.paths(), ["a.txt"]);

    // Refused before the content is sent, which is not being offline.
    server.answer(|r| (r.method == "PUT").then(|| status("413 Content Too Large")));
    let large = "x".repeat(4 * 1024 * 1024);
    let refused = upload(&engine, "c.txt", &large, None);
    assert!(matches!(refused, Err(EngineError::Other(_))), "{refused:?}");
    // Accepted before it is sent: the server cannot have it.
    server.answer(|r| (r.method == "PUT").then(|| respond("201 Created", "ETag: \"v9\"\r\n", "")));
    let early = upload(&engine, "c.txt", &large, None);
    assert!(matches!(early, Err(EngineError::Other(_))), "{early:?}");
}

/// Fails each read and write.
struct Broken;

impl io::Read for Broken {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

impl io::Write for Broken {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::StorageFull.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Is interrupted by a signal before each read.
struct Interrupted<'a>(&'a [u8], bool);

impl io::Read for Interrupted<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.1 = !self.1;
        match self.1 {
            true => Err(io::ErrorKind::Interrupted.into()),
            false => self.0.read(buffer),
        }
    }
}

#[test]
fn a_local_failure_is_not_blamed_on_the_webdav_server() {
    let server = DavServer::with(&[("a.txt", "one")]);
    let engine = server.engine();
    let kind = |result: Result<Revision, EngineError>| match result {
        Err(EngineError::Local(error)) => error.kind(),
        result => panic!("{result:?}"),
    };
    let full = engine.fetch("a.txt", &mut Broken);
    assert_eq!(kind(full), io::ErrorKind::StorageFull);
    let unreadable = engine.upload("b.txt", &mut Broken, 3, None);
    assert_eq!(kind(unreadable), io::ErrorKind::PermissionDenied);
    assert_eq!(server.paths(), ["a.txt"]);

    engine
        .upload("b.txt", &mut Interrupted(b"two", false), 3, None)
        .unwrap();
    assert_eq!(server.read("b.txt").unwrap(), "two");
}

#[test]
fn an_encoded_webdav_download_is_refused() {
    let server = DavServer::with(&[("a.txt", "one")]);
    let headers = "ETag: \"v1\"\r\nContent-Encoding: gzip\r\n";
    server.answer(move |r| (r.method == "GET").then(|| respond("200 OK", headers, "packed")));
    let mut content = Vec::new();
    let result = server.engine().fetch("a.txt", &mut content);
    assert!(matches!(result, Err(EngineError::Other(_))), "{result:?}");
    assert_eq!(content, b"");
}

#[test]
fn the_folders_of_a_new_webdav_file_are_created_safely() {
    // Another device creates the folder first.
    let server = DavServer::with(&[("file", "one")]);
    let engine = server.engine();
    server.write_before_next("MKCOL", "new/b.txt", "theirs");
    upload(&engine, "new/a.txt", "mine", None).unwrap();
    assert_eq!(server.paths(), ["file", "new/a.txt", "new/b.txt"]);

    // A file is in the way, or the folder is refused: nothing is sent.
    let sent = server.requests().len();
    for path in ["file/a.txt", "file/deep/a.txt"] {
        let result = upload(&engine, path, "mine", None);
        assert!(
            matches!(result, Err(EngineError::Other(_))),
            "{path}: {result:?}"
        );
    }
    server.answer(|r| (r.method == "MKCOL").then(|| status("403 Forbidden")));
    let refused = upload(&engine, "other/a.txt", "mine", None);
    assert!(matches!(refused, Err(EngineError::Other(_))), "{refused:?}");
    let requests = server.requests().split_off(sent);
    assert!(
        !requests.iter().any(|line| line.starts_with("PUT")),
        "{requests:?}"
    );
    assert_eq!(server.read("file").unwrap(), "one");
}

#[test]
fn a_webdav_file_that_is_deleted_or_changed_meanwhile_is_told_apart() {
    let server = DavServer::with(&[("a.txt", "one")]);
    let engine = server.engine();
    let revision = engine.revision("a.txt").unwrap();
    // Some servers answer so when `If-Match` names a file that is gone. As a
    // mismatch, it makes the core look again.
    server.answer(|r| (r.method == "PUT").then(|| status("404 Not Found")));
    let gone = upload(&engine, "a.txt", "mine", Some(&revision));
    assert!(
        matches!(gone, Err(EngineError::RevisionMismatch)),
        "{gone:?}"
    );
    // For a new file it is the folder that is gone.
    let no_folder = upload(&engine, "b.txt", "mine", None);
    assert!(
        matches!(no_folder, Err(EngineError::Other(_))),
        "{no_folder:?}"
    );

    server.answer(|r| (r.method == "DELETE").then(|| status("404 Not Found")));
    let gone = engine.delete("a.txt", &revision);
    assert!(matches!(gone, Err(EngineError::NotFound)), "{gone:?}");
    server.write_before_next("DELETE", "a.txt", "theirs");
    let changed = engine.delete("a.txt", &revision);
    assert!(
        matches!(changed, Err(EngineError::RevisionMismatch)),
        "{changed:?}"
    );
    assert_eq!(server.read("a.txt").unwrap(), "theirs");
}

#[test]
fn a_webdav_answer_about_another_item_is_refused() {
    let server = DavServer::with(&[("a.txt", "one")]);
    let engine = server.engine();
    let a = file_entry(&format!("{COLLECTION}/a.txt"));
    let b = file_entry(&format!("{COLLECTION}/b.txt"));
    for entries in [b.clone(), format!("{b}{a}"), String::new()] {
        let answer = multistatus(&entries);
        server.answer(move |_| Some(answer.clone()));
        let result = engine.revision("a.txt");
        assert!(matches!(result, Err(EngineError::Other(_))), "{result:?}");
    }
}

#[test]
fn a_path_outside_the_webdav_collection_is_never_requested() {
    let server = DavServer::with(&[("a.txt", "one")]);
    let engine = server.engine();
    let revision = Revision::new("\"v1\"");
    for path in ["..", "../a.txt", "x/../../a.txt", "./a.txt", "x//a.txt"] {
        for result in [
            engine.list(path).map(drop),
            engine.revision(path).map(drop),
            engine.fetch(path, &mut Vec::new()).map(drop),
            upload(&engine, path, "mine", Some(&revision)).map(drop),
            upload(&engine, path, "mine", None).map(drop),
            engine.delete(path, &revision),
            engine.web_url(path).map(drop),
            engine.versions(path).map(drop),
        ] {
            assert!(
                matches!(result, Err(EngineError::Other(_))),
                "{path}: {result:?}"
            );
        }
    }
    assert_eq!(server.requests(), [""; 0]);
}

/// The proxy is read from the environment, so this runs one of the other tests
/// again, in a process where it is set.
#[test]
fn a_proxy_never_sees_a_loopback_webdav_account() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    let visits = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&visits);
    std::thread::spawn(move || {
        // Hangs up at once, so that a use of the proxy fails the test quickly.
        for _visit in proxy.incoming() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_webdav_drive_lists_downloads_and_uploads"])
        .env("ALL_PROXY", address)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}"
    );
    assert_eq!(visits.load(Ordering::SeqCst), 0);
}

#[test]
fn an_unsafe_webdav_account_is_refused() {
    let new = |url: &str| WebDav::new(url, USER, PASSWORD);
    for url in [
        "https://cloud.example/remote.php/dav/files/alice",
        "https://cloud.example:8443/",
        "http://127.0.0.1:8080/dav",
        "http://[::1]:8080/dav",
    ] {
        assert!(new(url).is_ok(), "{url}");
    }
    for url in [
        "http://cloud.example/dav",
        "http://192.168.0.2/dav",
        // A name can resolve to anything.
        "http://localhost/dav",
        "http://127.0.0.1.example/dav",
        "ftp://cloud.example/dav",
        "file:///dav",
        "cloud.example/dav",
        "https://alice@cloud.example/dav",
        "https://alice:s3cret@cloud.example/dav",
        "https://cloud.example/dav?x=1",
        "https://cloud.example/dav#x",
    ] {
        assert!(new(url).is_err(), "{url}");
    }
    assert!(WebDav::new("https://cloud.example/", "a:b", PASSWORD).is_err());

    let shown = format!("{:?}", new("https://cloud.example/dav").unwrap());
    for private in [PASSWORD, USER, "cloud.example", "Basic"] {
        assert!(!shown.contains(private), "{shown}");
    }
}

#[test]
fn a_webdav_web_address_needs_a_nextcloud_file_id() {
    let server = DavServer::with(&[("a.txt", "one")]);
    let engine = server.engine();
    assert_eq!(engine.web_url("a.txt").unwrap(), None);
    server.set_file_id("4711");
    let origin = server.url().replace(COLLECTION, "");
    let expected = format!("{origin}/cloud/index.php/f/4711");
    assert_eq!(engine.web_url("a.txt").unwrap(), Some(expected));
    for id in ["", " ", "12/../../x", "-1", "١"] {
        server.set_file_id(id);
        assert_eq!(engine.web_url("a.txt").unwrap(), None, "{id}");
    }
    // Asking changes nothing on the server.
    server.each_request(|request| assert_eq!(request.method, "PROPFIND"));

    // Another WebDAV server has no such page.
    let server = DavServer::with(&[]);
    let id = "<d:resourcetype/><oc:fileid>1</oc:fileid>";
    server.answer(move |_| Some(multistatus(&entry("/dav/a.txt", id))));
    let url = server.url().replace(COLLECTION, "/dav");
    let engine = WebDav::new(&url, USER, PASSWORD).unwrap();
    assert_eq!(engine.web_url("a.txt").unwrap(), None);
}

/// Two versions, as the server tells them and as the engine does.
const EARLIER: [(&str, &str, usize); 2] = [
    ("1445412480", "Wed, 21 Oct 2015 07:28:00 GMT", 3),
    ("784111777", "Sun, 06 Nov 1994 08:49:37 GMT", 0),
];

fn earlier() -> Vec<Version> {
    let version = |id: &str, modified, size| Version {
        id: id.to_owned(),
        modified,
        size,
    };
    vec![
        version("1445412480", 1_445_412_480, 3),
        version("784111777", 784_111_777, 0),
    ]
}

/// A server with the versions app and one file, which has a file id.
fn versioned(versions: &[(&str, &str, usize)]) -> DavServer {
    let server = DavServer::with(&[("docs/a.txt", "current")]);
    server.set_file_id("4711");
    server.set_versions("docs/a.txt", versions);
    server
}

#[test]
fn earlier_webdav_versions_are_listed_without_the_current_one() {
    let server = versioned(&EARLIER);
    let versions = server.engine().versions("docs/a.txt").unwrap();
    assert_eq!(versions, Some(earlier()));
}

#[test]
fn listing_webdav_versions_only_sends_propfind() {
    let server = versioned(&EARLIER);
    server.engine().versions("docs/a.txt").unwrap();
    let file = format!("PROPFIND {COLLECTION}/docs/a.txt");
    let versions = format!("PROPFIND {VERSIONS}/4711/");
    assert_eq!(server.requests(), [file.clone(), versions, file]);
}

#[test]
fn an_older_webdav_server_that_omits_the_current_version_keeps_all() {
    let server = versioned(&EARLIER);
    server.omit_current_version();
    let versions = server.engine().versions("docs/a.txt").unwrap();
    assert_eq!(versions, Some(earlier()));
}

#[test]
fn a_webdav_file_with_only_its_current_version_has_an_empty_list() {
    let server = versioned(&[]);
    let versions = server.engine().versions("docs/a.txt").unwrap();
    assert_eq!(versions, Some(Vec::new()));
}

#[test]
fn a_webdav_server_without_the_versions_app_has_no_history() {
    let server = DavServer::with(&[("a.txt", "one")]);
    server.set_file_id("4711");
    assert_eq!(server.engine().versions("a.txt").unwrap(), None);
    assert_eq!(server.requests().len(), 3);
}

#[test]
fn a_webdav_file_without_a_usable_file_id_has_no_history() {
    let server = DavServer::with(&[("a.txt", "one")]);
    let engine = server.engine();
    assert_eq!(engine.versions("a.txt").unwrap(), None);
    for id in ["", " ", "12/../../x", "-1", "١"] {
        server.set_file_id(id);
        assert_eq!(engine.versions("a.txt").unwrap(), None, "{id}");
    }
    // Only the file itself is looked up.
    let file = format!("PROPFIND {COLLECTION}/a.txt");
    assert!(server.requests().iter().all(|request| *request == file));
}

#[test]
fn a_webdav_server_that_is_not_nextcloud_has_no_version_history() {
    for collection in [
        "/dav",
        "/webdav",
        "/remote.php/webdavs",
        "/remote.php/dav/files",
        "/remote.php/x/dav/files/alice",
    ] {
        let server = DavServer::with(&[]);
        let id = "<d:resourcetype/><oc:fileid>1</oc:fileid>";
        let file = entry(&format!("{collection}/a.txt"), id);
        server.answer(move |_| Some(multistatus(&file)));
        let url = server.url().replace(COLLECTION, collection);
        let engine = WebDav::new(&url, USER, PASSWORD).unwrap();
        assert_eq!(engine.versions("a.txt").unwrap(), None, "{collection}");
        assert_eq!(server.requests().len(), 1, "{collection}");
    }
}

#[test]
fn versions_of_a_missing_webdav_file_or_a_folder_are_not_found() {
    let server = versioned(&EARLIER);
    for path in ["missing", "docs", ""] {
        let result = server.engine().versions(path);
        assert!(
            matches!(result, Err(EngineError::NotFound)),
            "{path}: {result:?}"
        );
    }
}

/// The user id is in the address. A person may sign in with another name, and
/// the account may be a folder below the user's files.
#[test]
fn webdav_versions_are_those_of_the_user_in_the_address() {
    let files = "/remote.php/dav/files/id%20of%40alice/sub";
    let versions = "/remote.php/dav/versions/id%20of%40alice/versions/7/";
    let server = DavServer::with(&[]);
    server.answer(move |request| {
        let date = "<d:getlastmodified>Tue, 14 Nov 2023 22:13:20 GMT</d:getlastmodified>";
        let file = format!("<d:resourcetype/><oc:fileid>7</oc:fileid>{date}");
        let folder = "<d:resourcetype><d:collection/></d:resourcetype>";
        Some(if request.target == versions {
            multistatus(&entry(versions, folder))
        } else {
            multistatus(&entry(&format!("{files}/a.txt"), &file))
        })
    });
    let url = server.url().replace(COLLECTION, files);
    let engine = WebDav::new(&url, USER, PASSWORD).unwrap();
    assert_eq!(engine.versions("a.txt").unwrap(), Some(Vec::new()));
    let file = format!("PROPFIND {files}/a.txt");
    let expected = [file.clone(), format!("PROPFIND {versions}"), file];
    assert_eq!(server.requests(), expected);
}

/// GNOME Online Accounts gives every Nextcloud account this address. The user id
/// is not in it, and is not the name used to sign in.
#[test]
fn webdav_versions_are_listed_at_the_address_of_online_accounts() {
    let server = versioned(&EARLIER);
    let versions = server.account_engine().versions("docs/a.txt").unwrap();
    assert_eq!(versions, Some(earlier()));
    let file = format!("PROPFIND {ACCOUNT_COLLECTION}/docs/a.txt");
    let user = format!("PROPFIND {DAV_ROOT}");
    let versions = format!("PROPFIND {VERSIONS}/4711/");
    assert_eq!(server.requests(), [file.clone(), user, versions, file]);

    // The account may also be a folder below the user's files.
    let url = format!("{}/docs", server.account_url());
    let engine = WebDav::new(&url, USER, PASSWORD).unwrap();
    assert_eq!(engine.versions("a.txt").unwrap(), Some(earlier()));
}

/// Lists the versions at the address of Online Accounts when the server answers
/// with `root` for [`DAV_ROOT`]. Also gives the requests after the first one,
/// which is for the file.
fn versions_as(root: Vec<u8>) -> (Result<Option<Vec<Version>>, EngineError>, Vec<String>) {
    let server = versioned(&EARLIER);
    server.answer(move |request| (request.target == DAV_ROOT).then(|| root.clone()));
    let result = server.account_engine().versions("docs/a.txt");
    (result, server.requests().split_off(1))
}

fn principal(href: &str) -> String {
    format!("<d:current-user-principal><d:href>{href}</d:href></d:current-user-principal>")
}

#[test]
fn a_webdav_user_id_is_decoded_and_encoded_again() {
    let users = format!("{DAV_ROOT}principals/users");
    for (href, id) in [
        (format!("{users}/id%20of@alice/"), "id%20of%40alice"),
        (format!("{users}/%C3%A9/"), "%C3%A9"),
        // The scheme and port can be wrong behind a reverse proxy.
        (format!("https://127.0.0.1:1{users}/alice-id/"), "alice-id"),
    ] {
        let (_, requests) = versions_as(dav_root(&principal(&href)));
        let versions = format!("PROPFIND {DAV_ROOT}versions/{id}/versions/4711/");
        assert_eq!(requests[1], versions, "{href}");
    }
}

#[test]
fn a_webdav_user_id_from_a_bad_principal_is_never_requested() {
    let users = format!("{DAV_ROOT}principals/users");
    let mut answers: Vec<Vec<u8>> = [
        // Another host.
        format!("https://elsewhere.example{users}/s3cret/"),
        format!("//elsewhere.example{users}/s3cret/"),
        format!("ftp://127.0.0.1{users}/s3cret/"),
        // Not one component in the right place.
        format!("{users}/s3cret/more/"),
        format!("{users}//s3cret/"),
        format!("{users}/s3cret//"),
        format!("{users}/s3cret"),
        format!("{users}/"),
        format!("{users}//"),
        users.clone(),
        format!("{DAV_ROOT}principals/groups/s3cret/"),
        "/remote.php/dav/principals/users/s3cret/".to_owned(),
        "principals/users/s3cret/".to_owned(),
        // Leads elsewhere.
        format!("{users}/./"),
        format!("{users}/../"),
        format!("{users}/%2E%2e/"),
        format!("{users}/s3cret%2F..%2Fbob/"),
        format!("{users}/s3cret/?x"),
        format!("{users}/s3cret/#x"),
        String::new(),
    ]
    .iter()
    .map(|href| dav_root(&principal(href)))
    .collect();
    let good = principal(&format!("{users}/s3cret/"));
    let folder = "<d:resourcetype><d:collection/></d:resourcetype>";
    let own = entry(DAV_ROOT, &format!("{folder}{good}"));
    answers.extend([
        dav_root(""),
        dav_root("<d:current-user-principal><d:unauthenticated/></d:current-user-principal>"),
        // About another item, or more than one.
        multistatus(&own.replace(DAV_ROOT, "/cloud/")),
        multistatus(&format!("{own}{own}")),
        multistatus(""),
    ]);
    for answer in answers {
        let shown = String::from_utf8(answer.clone()).unwrap();
        let (result, requests) = versions_as(answer);
        let Err(EngineError::Other(text)) = &result else {
            panic!("{shown}: {result:?}");
        };
        for private in ["s3cret", "alice", "127.0.0.1", "elsewhere", "remote.php"] {
            assert!(!text.contains(private), "{text}");
        }
        assert_eq!(requests, [format!("PROPFIND {DAV_ROOT}")], "{shown}");
    }
}

#[test]
fn a_webdav_server_that_does_not_answer_who_is_signed_in_is_told_apart() {
    // Not a Nextcloud, or one too old to have versions there.
    let (result, _) = versions_as(status("404 Not Found"));
    assert_eq!(result.unwrap(), None);
    let (result, _) = versions_as(status("403 Forbidden"));
    assert!(matches!(result, Err(EngineError::Other(_))), "{result:?}");
    let (result, _) = versions_as(status("503 Service Unavailable"));
    assert!(matches!(result, Err(EngineError::Offline)), "{result:?}");
}

/// Lists the versions when the server answers with `entries` for them.
fn versions_from(entries: &str) -> Result<Option<Vec<Version>>, EngineError> {
    let server = versioned(&[]);
    let answer = multistatus(entries);
    server.answer(move |request| {
        let versions = request.target.starts_with(VERSIONS);
        versions.then(|| answer.clone())
    });
    server.engine().versions("docs/a.txt")
}

/// Checks that one bad entry among good ones fails the whole call, and that the
/// error does not tell what the server sent.
fn assert_versions_refused(own: &str, bad: &str) {
    let good = version_entry("4711/1", GOOD_DATE, "3");
    let result = versions_from(&format!("{own}{good}{bad}"));
    let Err(EngineError::Other(text)) = &result else {
        panic!("{own}{bad}: {result:?}");
    };
    for private in ["4711", "s3cret", "alice", "127.0.0.1", "remote.php"] {
        assert!(!text.contains(private), "{text}");
    }
}

const GOOD_DATE: &str = "Wed, 21 Oct 2015 07:28:00 GMT";

/// `path` is below the collection of all versions.
fn version_entry(path: &str, date: &str, size: &str) -> String {
    let properties = format!(
        "<d:resourcetype/><d:getlastmodified>{date}</d:getlastmodified>\
         <d:getcontentlength>{size}</d:getcontentlength>"
    );
    entry(&format!("{VERSIONS}/{path}"), &properties)
}

fn own_entry() -> String {
    let folder = "<d:resourcetype><d:collection/></d:resourcetype>";
    entry(&format!("{VERSIONS}/4711/"), folder)
}

#[test]
fn a_webdav_version_from_elsewhere_fails_the_whole_list() {
    // The same shape is fine in its place, also without an ETag.
    let good = version_entry("4711/1", GOOD_DATE, "3");
    let versions = versions_from(&format!("{}{good}", own_entry())).unwrap();
    assert_eq!(versions.unwrap().len(), 1);

    let folder = "<d:resourcetype><d:collection/></d:resourcetype>";
    for bad in [
        // Another file's, a nested one, a folder, and a name that is not UTF-8.
        version_entry("4712/s3cret", GOOD_DATE, "3"),
        version_entry("4711/s3cret/2", GOOD_DATE, "3"),
        entry(&format!("{VERSIONS}/4711/s3cret/"), folder),
        version_entry("4711/s3cret%FF", GOOD_DATE, "3"),
        file_entry(&format!("{COLLECTION}/s3cret")),
    ] {
        assert_versions_refused(&own_entry(), &bad);
    }
}

#[test]
fn a_webdav_version_with_a_bad_size_or_time_fails_the_whole_list() {
    for size in ["", "-1", "+1", "1.5", "s3cret", "99999999999999999999"] {
        assert_versions_refused(&own_entry(), &version_entry("4711/2", GOOD_DATE, size));
    }
    for date in ["", "s3cret", "1445412480", "Wed, 32 Oct 2015 07:28:00 GMT"] {
        assert_versions_refused(&own_entry(), &version_entry("4711/2", date, "3"));
    }
    for property in [
        "<d:getcontentlength>3</d:getcontentlength>".to_owned(),
        format!("<d:getlastmodified>{GOOD_DATE}</d:getlastmodified>"),
    ] {
        let properties = format!("<d:resourcetype/>{property}");
        let bad = entry(&format!("{VERSIONS}/4711/2"), &properties);
        assert_versions_refused(&own_entry(), &bad);
    }
}

#[test]
fn a_webdav_version_list_without_its_own_collection_fails() {
    assert_versions_refused("", "");
    // There, but as a file.
    assert_versions_refused(&version_entry("4711/", GOOD_DATE, "3"), "");
}

#[test]
fn a_webdav_file_that_changes_while_its_versions_are_listed_is_a_mismatch() {
    let file = |id: &str, etag: &str, date: &str| {
        let properties = format!(
            "<d:resourcetype/><d:getetag>&quot;{etag}&quot;</d:getetag><oc:fileid>{id}</oc:fileid>\
             <d:getlastmodified>{date}</d:getlastmodified>"
        );
        multistatus(&entry(&format!("{COLLECTION}/docs/a.txt"), &properties))
    };
    let before = file("4711", "x", GOOD_DATE);
    for after in [
        file("4712", "x", GOOD_DATE),
        file("4711", "y", GOOD_DATE),
        file("4711", "x", "Wed, 21 Oct 2015 07:28:01 GMT"),
    ] {
        // With the versions app, and without it.
        for server in [versioned(&EARLIER), DavServer::with(&[])] {
            let mut answers = vec![after.clone(), before.clone()];
            server.answer(move |request| {
                let versions = request.target.starts_with(VERSIONS);
                (!versions).then(|| answers.pop().unwrap())
            });
            let result = server.engine().versions("docs/a.txt");
            assert!(
                matches!(result, Err(EngineError::RevisionMismatch)),
                "{result:?}"
            );
        }
    }
}

#[test]
fn a_webdav_file_deleted_while_its_versions_are_listed_is_not_found() {
    let server = versioned(&EARLIER);
    let mut requests = 0;
    server.answer(move |_| {
        requests += 1;
        (requests == 3).then(|| status("404 Not Found"))
    });
    let result = server.engine().versions("docs/a.txt");
    assert!(matches!(result, Err(EngineError::NotFound)), "{result:?}");
}

#[test]
fn a_webdav_file_without_a_valid_time_works_but_its_versions_fail() {
    for date in ["", "<d:getlastmodified>yesterday</d:getlastmodified>"] {
        let server = versioned(&EARLIER);
        let properties = format!(
            "<d:resourcetype/><d:getetag>&quot;x&quot;</d:getetag><oc:fileid>4711</oc:fileid>{date}"
        );
        let file = multistatus(&entry(&format!("{COLLECTION}/docs/a.txt"), &properties));
        server.answer(move |request| {
            let versions = request.target.starts_with(VERSIONS);
            (!versions).then(|| file.clone())
        });
        let engine = server.engine();
        assert_eq!(engine.revision("docs/a.txt").unwrap().as_str(), "\"x\"");
        assert!(engine.web_url("docs/a.txt").unwrap().is_some());
        let result = engine.versions("docs/a.txt");
        assert!(matches!(result, Err(EngineError::Other(_))), "{result:?}");
    }
}

/// [`versioned`] with content for the newer of [`EARLIER`].
fn restorable() -> DavServer {
    let server = versioned(&EARLIER);
    server.set_version_content("1445412480", "old");
    server
}

fn moves(server: &DavServer) -> usize {
    let requests = server.requests();
    requests.iter().filter(|r| r.starts_with("MOVE ")).count()
}

#[test]
fn a_webdav_version_is_restored_with_a_move_into_restore_target() {
    for account in [false, true] {
        let server = restorable();
        let engine = match account {
            true => server.account_engine(),
            false => server.engine(),
        };
        let revision = engine.revision("docs/a.txt").unwrap();
        let restored = engine.restore("docs/a.txt", "1445412480", &revision);
        assert_eq!(restored.unwrap(), Some(()));
        assert_eq!(server.read("docs/a.txt").unwrap(), "old");
        let mut destination = None;
        server.each_request(|request| {
            if request.method == "MOVE" {
                assert_eq!(request.target, format!("{VERSIONS}/4711/1445412480"));
                destination = request.header("destination").map(str::to_owned);
            }
        });
        let root = VERSIONS.strip_suffix("/versions").unwrap();
        let origin = server.url().replace(COLLECTION, "");
        assert_eq!(destination, Some(format!("{origin}{root}/restore/target")));
        assert_eq!(moves(&server), 1);
        // The replaced content is an earlier version now.
        let versions = engine.versions("docs/a.txt").unwrap().unwrap();
        assert!(versions.iter().any(|v| v.size == 7), "{versions:?}");
    }
}

#[test]
fn a_webdav_restore_of_an_unsafe_or_unlisted_id_sends_no_move() {
    let server = restorable();
    let engine = server.engine();
    let revision = engine.revision("docs/a.txt").unwrap();
    // `current` is listed, but it is the current version.
    for id in ["", ".", "..", "a/b", "../../x", "current", "999"] {
        let result = engine.restore("docs/a.txt", id, &revision);
        assert!(
            matches!(result, Err(EngineError::NotFound)),
            "{id}: {result:?}"
        );
    }
    assert_eq!(moves(&server), 0);
}

#[test]
fn a_webdav_restore_of_a_changed_file_sends_no_move() {
    let server = restorable();
    let engine = server.engine();
    let revision = engine.revision("docs/a.txt").unwrap();
    server.write("docs/a.txt", "newer");
    let result = engine.restore("docs/a.txt", "1445412480", &revision);
    assert!(matches!(result, Err(EngineError::RevisionMismatch)));
    // And one that changes while its versions are listed.
    let revision = engine.revision("docs/a.txt").unwrap();
    let file = format!("{COLLECTION}/docs/a.txt");
    let mut seen = 0;
    let state = server.writer();
    server.answer(move |request| {
        if request.method == "PROPFIND" && request.target == file {
            seen += 1;
            if seen == 2 {
                state("docs/a.txt", "newest");
            }
        }
        None
    });
    let result = engine.restore("docs/a.txt", "1445412480", &revision);
    assert!(
        matches!(result, Err(EngineError::RevisionMismatch)),
        "{result:?}"
    );
    assert_eq!(moves(&server), 0);
    assert_eq!(server.read("docs/a.txt").unwrap(), "newest");
}

#[test]
fn a_webdav_restore_that_changes_nothing_fails() {
    let server = restorable();
    let engine = server.engine();
    let revision = engine.revision("docs/a.txt").unwrap();
    server.answer(|request| (request.method == "MOVE").then(|| status("201 Created")));
    let result = engine.restore("docs/a.txt", "1445412480", &revision);
    assert!(matches!(result, Err(EngineError::Other(_))), "{result:?}");
    assert_eq!(server.read("docs/a.txt").unwrap(), "current");
}

#[test]
fn a_refused_webdav_restore_keeps_the_error_mapping() {
    for (line, offline) in [
        ("404 Not Found", false),
        ("403 Forbidden", false),
        ("302 Found", false),
        ("503 Service Unavailable", true),
    ] {
        let server = restorable();
        let engine = server.engine();
        let revision = engine.revision("docs/a.txt").unwrap();
        server.answer(move |request| (request.method == "MOVE").then(|| status(line)));
        let result = engine.restore("docs/a.txt", "1445412480", &revision);
        match offline {
            true => assert!(matches!(result, Err(EngineError::Offline)), "{result:?}"),
            false => assert!(matches!(result, Err(EngineError::Other(_))), "{result:?}"),
        }
        assert_eq!(moves(&server), 1, "{line}");
    }
}

#[test]
fn a_webdav_server_without_a_history_restores_nothing() {
    let server = DavServer::with(&[("a.txt", "current")]);
    let engine = server.engine();
    let revision = engine.revision("a.txt").unwrap();
    for file_id in [None, Some("4711")] {
        if let Some(id) = file_id {
            server.set_file_id(id);
        }
        let result = engine.restore("a.txt", "1", &revision);
        assert_eq!(result.unwrap(), None);
    }
    assert_eq!(moves(&server), 0);
}

/// A server with the sharing app and one shared file.
fn shared(shares: &[(u32, u32, &str)]) -> DavServer {
    let server = DavServer::with(&[("docs/a b&c.txt", "one")]);
    server.set_shares("docs/a b&c.txt", shares);
    server
}

fn a_share(kind: ShareKind, access: Access, name: Option<&str>) -> Share {
    Share {
        kind,
        access,
        name: name.map(str::to_owned),
    }
}

#[test]
fn webdav_shares_are_listed_without_their_links_and_tokens() {
    let server = shared(&[
        (0, 1, "Bob"),
        (6, 3, "carol@other.example"),
        (1, 17, "Staff"),
        (3, 1, "s3cret"),
        (3, 15, ""),
        (4, 9, "dan@mail.example"),
        (10, 5, ""),
    ]);
    let shares = server.engine().shares("docs/a b&c.txt").unwrap().unwrap();
    let expected = [
        a_share(ShareKind::Person, Access::View, Some("Bob")),
        a_share(ShareKind::Person, Access::Edit, Some("carol@other.example")),
        a_share(ShareKind::Group, Access::View, Some("Staff")),
        a_share(ShareKind::PublicLink, Access::View, None),
        a_share(ShareKind::PublicLink, Access::Edit, None),
        a_share(ShareKind::Other, Access::Edit, Some("dan@mail.example")),
        a_share(ShareKind::Other, Access::Edit, None),
    ];
    assert_eq!(shares, expected);
    assert!(!format!("{shares:?}").contains("s3cret"));
}

#[test]
fn listing_webdav_shares_only_sends_get() {
    // Both addresses of an account, neither of which needs the user id.
    let request = format!("GET {SHARES}?path=/docs/a%20b%26c.txt&reshares=true");
    for account in [false, true] {
        let server = shared(&[(0, 1, "Bob")]);
        let engine = match account {
            true => server.account_engine(),
            false => server.engine(),
        };
        engine.shares("docs/a b&c.txt").unwrap();
        assert_eq!(server.requests(), [request.as_str()]);
        server.each_request(|request| {
            assert_eq!(request.header("ocs-apirequest"), Some("true"));
        });
    }
}

#[test]
fn webdav_shares_of_a_folder_below_the_user_files_use_the_path_from_there() {
    let server = DavServer::with(&[]);
    server.answer(|_| Some(ocs("200 OK", 200, "")));
    let url = format!("{}/My%20Folder", server.url());
    let engine = WebDav::new(&url, USER, PASSWORD).unwrap();
    assert_eq!(engine.shares("a.txt").unwrap(), Some(Vec::new()));
    let request = format!("GET {SHARES}?path=/My%20Folder/a.txt&reshares=true");
    assert_eq!(server.requests(), [request]);
}

#[test]
fn a_webdav_server_without_the_sharing_api_has_no_sharing() {
    let server = DavServer::with(&[("a.txt", "one")]);
    assert_eq!(server.engine().shares("a.txt").unwrap(), None);
    server.answer(|_| Some(status("404 Not Found")));
    assert_eq!(server.engine().shares("a.txt").unwrap(), None);
}

#[test]
fn a_share_with_an_unusable_id_or_name_fails_the_list_of_share_ids() {
    let element = |id: &str, name: &str, label: &str, creator: &str, time: &str| {
        format!(
            "<element><id>{id}</id><share_type>0</share_type><permissions>1</permissions>\
             <item_type>file</item_type><share_with_displayname>{name}</share_with_displayname>\
             <label>{label}</label><displayname_owner>{creator}</displayname_owner>\
             <stime>{time}</stime></element>"
        )
    };
    let server = DavServer::with(&[("a.txt", "one")]);
    let drive_dir = tempfile::tempdir().unwrap();
    let drive = Drive::new(drive_dir.path(), Arc::new(server.account_engine())).unwrap();
    let listed = |element: String| {
        let answer = ocs("200 OK", 200, &element);
        server.answer(move |_| Some(answer.clone()));
        drive.share_ids("a.txt")
    };

    let longest = "9".repeat(20);
    let shares = listed(element(&longest, "Bob", "", "Alice", "1")).unwrap();
    assert_eq!(
        (shares[0].id.as_str(), &shares[0].label),
        (&*longest, &None)
    );

    let long = "n".repeat(1025);
    let bad = [
        element("", "Bob", "", "Alice", "1"),
        element(&"9".repeat(21), "Bob", "", "Alice", "1"),
        element("7/s3cret", "Bob", "", "Alice", "1"),
        element("7", "s3cret&#10;", "", "Alice", "1"),
        element("7", "s3cret\u{2028}", "", "Alice", "1"),
        element("7", "Bob", "s3cret\u{2029}", "Alice", "1"),
        element("7", "Bob", &long, "Alice", "1"),
        element("7", "Bob", "", "s3cret&#9;", "1"),
        element("7", "Bob", "", "", "1"),
        element("7", "Bob", "", "Alice", "s3cret"),
        // Two shares with one id cannot be told apart.
        element("7", "Bob", "", "Alice", "1").repeat(2),
    ];
    for element in bad {
        let result = listed(element.clone());
        let error = result.expect_err(&element);
        assert!(!format!("{error} {error:?}").contains("Bob"), "{error:?}");
    }
}

#[test]
fn a_webdav_server_that_is_not_nextcloud_is_not_asked_for_shares() {
    for collection in ["/dav", "/webdav", "/remote.php/dav/files"] {
        let server = DavServer::with(&[]);
        let url = server.url().replace(COLLECTION, collection);
        let engine = WebDav::new(&url, USER, PASSWORD).unwrap();
        assert_eq!(engine.shares("a.txt").unwrap(), None, "{collection}");
        assert!(server.requests().is_empty(), "{collection}");
    }
}

#[test]
fn webdav_shares_of_a_missing_file_or_a_folder_are_not_found() {
    let server = shared(&[(0, 1, "Bob")]);
    server.set_shares("docs", &[(0, 1, "Bob")]);
    let engine = server.engine();
    // These name no file, so nothing is asked.
    for path in ["", "..", "docs/../.."] {
        let result = engine.shares(path);
        assert!(result.is_err(), "{path}: {result:?}");
    }
    assert!(server.requests().is_empty(), "{:?}", server.requests());
    for path in ["missing", "docs"] {
        let result = engine.shares(path);
        assert!(
            matches!(result, Err(EngineError::NotFound)),
            "{path}: {result:?}"
        );
    }
}

#[test]
fn malformed_webdav_shares_fail_the_whole_list() {
    let element = |kind: &str, permissions: &str, item: &str| {
        format!(
            "<element><share_type>{kind}</share_type><permissions>{permissions}</permissions>\
             <item_type>{item}</item_type></element>"
        )
    };
    let good = element("0", "1", "file");
    let server = DavServer::with(&[]);
    let listed = |answer: Vec<u8>| {
        server.answer(move |_| Some(answer.clone()));
        server.engine().shares("a.txt")
    };
    // Nextcloud indents its answers.
    let answer = ocs("200 OK", 200, &format!("\n  {good}\n  {good}\n "));
    assert_eq!(listed(answer).unwrap().unwrap().len(), 2);

    let mut bad: Vec<Vec<u8>> = [
        element("", "1", "file"),
        element("s3cret", "1", "file"),
        element("0", "", "file"),
        element("0", "-1", "file"),
        element("0", "1", "s3cret"),
        "<element/>".to_owned(),
        "<s3cret/>".to_owned(),
        good.replace("element>", "s3cret>"),
    ]
    .iter()
    .map(|bad| ocs("200 OK", 200, &format!("{good}{bad}")))
    .collect();
    bad.extend([
        ocs("200 OK", 997, &good),
        respond("200 OK", "", "s3cret"),
        respond(
            "200 OK",
            "",
            "<ocs><meta><statuscode>200</statuscode></meta></ocs>",
        ),
        respond(
            "200 OK",
            "",
            "<s3cret><meta><statuscode>200</statuscode></meta><data/></s3cret>",
        ),
        respond("200 OK", "", "<!DOCTYPE ocs [<!ENTITY a \"b\">]><ocs/>"),
        status("403 Forbidden"),
        status("302 Found"),
    ]);
    for answer in bad {
        let shown = String::from_utf8_lossy(&answer).into_owned();
        let result = listed(answer);
        let Err(EngineError::Other(text)) = &result else {
            panic!("{shown}: {result:?}");
        };
        assert!(!text.contains("s3cret"), "{text}");
    }
    let result = listed(status("503 Service Unavailable"));
    assert!(matches!(result, Err(EngineError::Offline)), "{result:?}");
}

/// A drive at the account's address over a server with `a.txt` and a folder.
fn searching(sharees: &[(u32, &str, &str, bool)]) -> (tempfile::TempDir, DavServer, Drive) {
    let dir = tempfile::tempdir().unwrap();
    let server = DavServer::with(&[("a.txt", "one"), ("docs/b.txt", "two")]);
    server.set_sharees(sharees);
    let drive = Drive::new(dir.path(), Arc::new(server.account_engine())).unwrap();
    drive.refresh(&|_| {}).unwrap();
    (dir, server, drive)
}

fn found(drive: &Drive) -> Result<Vec<(ShareKind, String, String)>, DriveError> {
    let found = drive.recipients("a.txt", "s3")?.into_iter();
    Ok(found.map(|r| (r.kind, r.id, r.name)).collect())
}

#[test]
fn a_recipient_search_sends_one_get_with_exactly_these_parameters() {
    let (_dir, server, drive) = searching(&[]);
    let before = server.requests().len();
    assert!(drive.recipients("a.txt", "a b&c=+é").unwrap().is_empty());
    let expected = format!(
        "GET {SHAREES}?search=a%20b%26c%3D%2B%C3%A9&itemType=file\
         &shareType%5B%5D=0&shareType%5B%5D=1&lookup=false&perPage=20"
    );
    assert_eq!(server.requests().split_off(before), [expected]);
}

#[test]
fn a_recipient_search_needs_two_characters_and_a_file() {
    let (_dir, server, drive) = searching(&[(0, "bob", "Bob", true)]);
    let before = server.requests().len();
    for query in ["", "a", "é"] {
        let error = drive.recipients("a.txt", query).unwrap_err();
        assert!(matches!(error, DriveError::BadQuery), "{error:?}");
    }
    for path in ["docs", "missing"] {
        let error = drive.recipients(path, "bo").unwrap_err();
        assert!(matches!(error, DriveError::NotFound), "{error:?}");
    }
    let error = drive.recipients("../a.txt", "bo").unwrap_err();
    assert!(matches!(error, DriveError::InvalidPath), "{error:?}");
    assert_eq!(server.requests().len(), before);
    assert_eq!(drive.recipients("a.txt", "éé").unwrap().len(), 1);
}

#[test]
fn a_recipient_search_does_not_count_what_the_server_or_the_eye_drops() {
    let (_dir, server, drive) = searching(&[]);
    let before = server.requests().len();
    // Nextcloud trims the query before it searches, NUL included.
    let padded = [
        "  ", "a ", " a", "\t\n", "\u{a0}a", "a\0", "\0\0", "bo\0", "a\tb",
    ];
    let unseen = ["a\u{200b}", "\u{200b}\u{200b}", "a\u{fe0f}", "a \u{feff}"];
    for query in padded.into_iter().chain(unseen) {
        let result = drive.recipients("a.txt", query);
        assert!(matches!(result, Err(DriveError::BadQuery)), "{query:?}");
    }
    assert_eq!(server.requests().len(), before);
    // What is around a long enough query is not sent.
    drive.recipients("a.txt", " bo\n").unwrap();
    let sent = server.requests().split_off(before);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("?search=bo&"), "{sent:?}");
}

#[test]
fn a_recipient_search_gives_at_most_20_people_and_groups() {
    let ids: Vec<String> = (0..30).map(|n| format!("user{n}")).collect();
    let mut sharees: Vec<(u32, &str, &str, bool)> = ids
        .iter()
        .map(|id| (0, id.as_str(), "Somebody", false))
        .collect();
    // A repeat, other kinds, and exact matches, which come first.
    sharees.extend([
        (0, "user0", "Somebody", false),
        (4, "mail@example.test", "Mail", false),
        (6, "far@elsewhere", "Far", true),
        (0, "staff", "A person", true),
        (1, "staff", "A group", true),
    ]);
    let (_dir, _server, drive) = searching(&sharees);
    let found = found(&drive).unwrap();
    assert_eq!(found.len(), 20);
    let row = |kind, id: &str, name: &str| (kind, id.to_owned(), name.to_owned());
    assert_eq!(found[0], row(ShareKind::Person, "staff", "A person"));
    assert_eq!(found[1], row(ShareKind::Group, "staff", "A group"));
    assert_eq!(found[2], row(ShareKind::Person, "user0", "Somebody"));
    assert_eq!(found[3], row(ShareKind::Person, "user1", "Somebody"));
}

#[test]
fn a_recipient_with_an_unusable_id_or_name_fails_the_search() {
    let long = "x".repeat(1025);
    let longest = "x".repeat(1024);
    let refused = [
        ("", "Name"),
        (long.as_str(), "Name"),
        ("s3cret&#10;", "Name"),
        ("s3cret&#x2028;", "Name"),
        ("s3cret&#x200B;", "Name"),
        ("s3cret&#xAD;", "Name"),
        ("s3cret&#x3164;", "Name"),
        ("s3cret&#xE0041;", "Name"),
        ("id", long.as_str()),
        ("id", "s3cret&#9;"),
        ("id", "s3cret&#x2029;"),
    ];
    for (id, name) in refused {
        let (_dir, _server, drive) = searching(&[(0, id, name, false)]);
        let error = found(&drive).unwrap_err();
        assert!(matches!(error, DriveError::Engine(_)), "{error:?}");
        assert!(!format!("{error}").contains("s3"), "{error}");
    }
    // The longest, and invisible characters in a name, which a dialog marks.
    for (id, name) in [(longest.as_str(), longest.as_str()), ("id", "a&#x200B;b")] {
        let (_dir, _server, drive) = searching(&[(0, id, name, false)]);
        assert_eq!(found(&drive).unwrap().len(), 1);
    }
}

#[test]
fn a_refused_or_impossible_recipient_search_is_told_apart() {
    let (_dir, server, drive) = searching(&[]);
    server.answer(|_| Some(status("429 Too Many Requests")));
    let error = drive.recipients("a.txt", "s3cret").unwrap_err();
    assert!(
        matches!(error, DriveError::Engine(EngineError::Other(_))),
        "{error:?}"
    );
    assert!(!format!("{error:?}").contains("s3cret"), "{error:?}");
    // Without the sharing app.
    server.answer(|_| Some(ocs("404 Not Found", 998, "")));
    let error = drive.recipients("a.txt", "bo").unwrap_err();
    assert!(matches!(error, DriveError::NoSharing), "{error:?}");
    server.answer(|_| Some(ocs("200 OK", 200, "<users/>")));
    let error = drive.recipients("a.txt", "bo").unwrap_err();
    assert!(matches!(error, DriveError::Engine(_)), "{error:?}");
}

#[test]
fn a_webdav_share_is_read_by_its_id() {
    let server = DavServer::with(&[("docs/a b&c.txt", "one")]);
    server.set_file_id("4711");
    server.set_shares("docs/a b&c.txt", &[(0, 17, "Bob"), (3, 1, "")]);
    let person = ShareState {
        file: Some("4711".into()),
        share_type: 0,
        recipient: Some("s3cret-id".into()),
        permissions: 17,
        owner: Some("alice-id".into()),
    };
    // A link has a secret where others have the recipient.
    let link = ShareState {
        share_type: 3,
        recipient: None,
        permissions: 1,
        ..person.clone()
    };
    let engine = server.engine();
    let read = engine.share_by_id("7").unwrap();
    assert_eq!(read, ShareById::Present(person));
    let read = engine.share_by_id("8").unwrap();
    assert!(!format!("{read:?}").contains("s3cret"));
    assert_eq!(read, ShareById::Present(link));
    assert_eq!(engine.share_by_id("9").unwrap(), ShareById::Gone);
    let asked = [7, 8, 9].map(|id| format!("GET {SHARES}/{id}"));
    assert_eq!(server.requests(), asked);
    server.each_request(|request| {
        assert_eq!(request.header("ocs-apirequest"), Some("true"));
    });
}

#[test]
fn only_the_apis_own_answer_says_that_a_webdav_share_is_gone() {
    let element = "<element><id>7</id><share_type>0</share_type>\
                   <permissions>1</permissions></element>";
    for (answer, offline) in [
        // An unknown address, with and without the OCS frame.
        (status("404 Not Found"), false),
        (ocs("404 Not Found", 998, ""), false),
        (
            respond("404 Not Found", "", "<html>Not found</html>"),
            false,
        ),
        (ocs("200 OK", 404, ""), false),
        (status("403 Forbidden"), false),
        (status("429 Too Many Requests"), false),
        (status("500 Internal Server Error"), false),
        (status("503 Service Unavailable"), true),
        // Unreadable.
        (respond("200 OK", "", "not XML"), false),
        (ocs("200 OK", 200, ""), false),
        (ocs("200 OK", 200, &format!("{element}{element}")), false),
        // Another share.
        (ocs("200 OK", 200, &element.replace(">7<", ">8<")), false),
        (ocs("200 OK", 200, &element.replace(">1<", ">all<")), false),
        // Cut off.
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\n<ocs>".to_vec(),
            true,
        ),
    ] {
        let server = shared(&[(0, 1, "Bob")]);
        let text = String::from_utf8_lossy(&answer).into_owned();
        server.answer(move |_| Some(answer.clone()));
        let result = server.engine().share_by_id("7");
        match offline {
            true => assert!(
                matches!(result, Err(EngineError::Offline)),
                "{text}: {result:?}"
            ),
            false => assert!(
                matches!(result, Err(EngineError::Other(_))),
                "{text}: {result:?}"
            ),
        }
    }
}

#[test]
fn a_webdav_share_id_that_is_not_digits_is_refused_without_a_request() {
    let server = shared(&[(0, 1, "Bob")]);
    for id in ["", "7/..", "../7", "7?path=/", "seven", "-7", "７"] {
        let result = server.engine().share_by_id(id);
        assert!(result.is_err(), "{id}: {result:?}");
    }
    assert_eq!(server.requests(), [""; 0]);
}
