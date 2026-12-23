//! The WebDAV engine under a drive, against the server in `support/webdav.rs`.
//! It has not been tested against a real Nextcloud.

mod support;

use std::cell::RefCell;
use std::fs;
use std::io;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use support::webdav::{
    entry, file_entry, multistatus, respond, status, DavServer, COLLECTION, PASSWORD, USER,
};
use tuna_clouddrive::drive::{Drive, DriveError, Event, ItemState, SyncReport};
use tuna_clouddrive::engine::{Engine, EngineError, ItemKind, Revision};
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
    for id in ["", "12/../../x", "-1", "١"] {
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
