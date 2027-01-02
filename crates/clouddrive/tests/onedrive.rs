//! The OneDrive engine, against the Graph server in `support/graph.rs`. It has
//! not been run against a real Microsoft account.

mod support;

use std::fs;
use std::io;
use std::sync::Arc;
use std::time::Instant;

use serde_json::json;
use support::graph::{GraphServer, TOKEN};
use support::webdav::respond;
use tuna_clouddrive::drive::{Drive, DriveError, Event, ItemState, SyncReport};
use tuna_clouddrive::engine::{Engine, EngineError, ItemKind, Revision};
use tuna_clouddrive::onedrive::{Case, Measurement, Probe, Step};

fn ctag(version: u64) -> Revision {
    Revision::new(format!("\"c:{{guid}},{version}\""))
}

fn fetched(engine: &impl Engine, path: &str) -> Result<(String, Revision), EngineError> {
    let mut content = Vec::new();
    let revision = engine.fetch(path, &mut content)?;
    Ok((String::from_utf8(content).unwrap(), revision))
}

fn is_sign_in(result: &Result<impl std::fmt::Debug, EngineError>) -> bool {
    matches!(result, Err(EngineError::Other(text)) if text.contains("sign in again"))
}

#[test]
fn onedrive_lists_and_fetches() {
    let server = GraphServer::with(&[
        ("a.txt", "one"),
        ("b.txt", "two"),
        ("c.txt", "three"),
        ("docs/d.txt", "four"),
    ]);
    server.set_page_size(2);
    let engine = server.engine();

    // Paging: the folder, and three files, in two pages.
    let items = engine.list("").unwrap();
    let names: Vec<_> = items.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(names, ["docs", "a.txt", "b.txt", "c.txt"]);
    assert_eq!(items[0].kind, ItemKind::Folder);
    assert_eq!((items[0].size, items[0].modified), (None, None));
    // The cTag is the revision, and the size and time are kept.
    assert_eq!(items[1].kind, ItemKind::File(ctag(1)));
    assert_eq!(items[1].size, Some(3));
    assert_eq!(items[1].modified, Some(1_699_999_981));
    assert_eq!(items[3].kind, ItemKind::File(ctag(3)));
    assert_eq!(server.requests().len(), 2);
    assert_eq!(engine.list("docs").unwrap().len(), 1);
    assert_eq!(engine.revision("docs/d.txt").unwrap(), ctag(4));

    // A change gives the file another cTag.
    server.write("a.txt", "one, and more");
    assert_eq!(engine.revision("a.txt").unwrap(), ctag(5));
    assert!(matches!(
        engine.revision("docs"),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        engine.revision("nothing.txt"),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(engine.list("a.txt"), Err(EngineError::NotFound)));

    // The token goes to Graph, each time, and to nobody else.
    let bearer = Some(format!("Bearer {TOKEN}"));
    assert!(server.requests().iter().all(|r| r.authorization == bearer));
    let (content, revision) = fetched(&engine, "a.txt").unwrap();
    assert_eq!((content.as_str(), revision), ("one, and more", ctag(5)));
    assert_eq!(fetched(&engine, "docs/d.txt").unwrap().0, "four");
    assert_eq!(server.downloads().len(), 2);
    assert!(server.downloads().iter().all(|r| r.authorization.is_none()));
    assert!(server.requests().iter().all(|r| r.authorization == bearer));

    // Not even when the download is sent on by a redirect.
    server.redirect_downloads(true);
    let before = server.downloads().len();
    assert_eq!(fetched(&engine, "b.txt").unwrap().0, "two");
    let downloads = server.downloads();
    assert_eq!(downloads.len() - before, 2);
    assert!(downloads.iter().all(|r| r.authorization.is_none()));
    server.redirect_downloads(false);

    // A notebook has no bytes.
    server.set_package("notes.one");
    server.write("notes.one", "");
    let items = engine.list("").unwrap();
    let notes = items.iter().find(|item| item.name == "notes.one").unwrap();
    assert_eq!(notes.kind, ItemKind::WebOnly);
    assert!(matches!(
        engine.fetch("notes.one", &mut Vec::new()),
        Err(EngineError::WebOnly)
    ));
    let web = engine.web_url("notes.one").unwrap();
    assert_eq!(web.as_deref(), Some("https://onedrive.example/notes.one"));

    // A file without a cTag, as for WebDAV without a strong ETag, is not
    // listed.
    server.omit_ctag("c.txt");
    assert!(matches!(engine.list(""), Err(EngineError::Other(_))));
    let fetch = engine.fetch("c.txt", &mut Vec::new());
    assert!(matches!(fetch, Err(EngineError::Other(_))));
    server.keep_ctag("c.txt");

    // The limits, the names, throttling and a token that expired, and no
    // write at all.
    onedrive_refuses_what_is_too_much_or_goes_elsewhere();
    onedrive_refuses_hostile_names();
    onedrive_maps_throttling_and_an_expired_token();
    onedrive_writes_nothing();
}

fn onedrive_refuses_what_is_too_much_or_goes_elsewhere() {
    let server = GraphServer::with(&[("a.txt", "one")]);
    let engine = server.engine();

    // An answer above the size limit.
    let huge = format!(r#"{{"value":[],"pad":"{}"}}"#, "x".repeat(64 * 1024 * 1024));
    server.answer(move |_| Some(respond("200 OK", "", &huge)));
    assert!(matches!(engine.list(""), Err(EngineError::Other(_))));

    // A collection without `value` is malformed, not an empty folder, also as
    // a later page.
    let next = format!("{}/me/drive/root/children?page=2", server.url());
    for body in [
        r#"{}"#.to_owned(),
        r#"{"value":null}"#.to_owned(),
        format!(r#"{{"@odata.nextLink":"{next}"}}"#),
    ] {
        server.answer(move |_| Some(respond("200 OK", "", &body)));
        assert!(matches!(engine.list(""), Err(EngineError::Other(_))));
    }
    let second_page = format!(r#"{{"value":[],"@odata.nextLink":"{next}"}}"#);
    server.answer(move |seen| {
        let body = if seen.target.contains("page=2") {
            r#"{"name":"not a collection"}"#
        } else {
            &second_page
        };
        Some(respond("200 OK", "", body))
    });
    assert!(matches!(engine.list(""), Err(EngineError::Other(_))));

    // A link to another server, which the token must not reach.
    let elsewhere =
        r#"{"value":[],"@odata.nextLink":"http://127.0.0.1:9/v1.0/me/drive/root/children"}"#;
    for link in [
        elsewhere,
        r#"{"value":[],"@odata.nextLink":"https://graph.example/v1.0/me/drive/root/children"}"#,
        r#"{"value":[],"@odata.nextLink":"/v1.0/me/drive/root/children"}"#,
    ] {
        server.answer(move |_| Some(respond("200 OK", "", link)));
        let before = server.requests().len();
        assert!(
            matches!(engine.list(""), Err(EngineError::Other(_))),
            "{link}"
        );
        assert_eq!(server.requests().len() - before, 1, "{link}");
    }

    // Pages that never end.
    let again = format!(
        r#"{{"value":[],"@odata.nextLink":"{}/me/drive/root/children"}}"#,
        server.url()
    );
    server.answer(move |_| Some(respond("200 OK", "", &again)));
    let before = server.requests().len();
    let started = Instant::now();
    assert!(matches!(engine.list(""), Err(EngineError::Other(_))));
    assert_eq!(server.requests().len() - before, 1000);
    assert!(started.elapsed().as_secs() < 60);
}

fn onedrive_refuses_hostile_names() {
    let server = GraphServer::with(&[("a.txt", "one")]);
    let engine = server.engine();

    // A path that names no item below the drive, or cannot be a name, sends
    // nothing.
    let long = "n".repeat(256);
    for path in [
        "..",
        "../a.txt",
        "x/../a.txt",
        "./a.txt",
        "x//a.txt",
        "/a.txt",
        "bad\u{1}name",
        "bad\nname",
        long.as_str(),
    ] {
        assert!(
            matches!(engine.revision(path), Err(EngineError::Other(_))),
            "{path:?}"
        );
        let fetch = engine.fetch(path, &mut Vec::new());
        assert!(matches!(fetch, Err(EngineError::Other(_))), "{path:?}");
        assert!(
            matches!(engine.list(path), Err(EngineError::Other(_))),
            "{path:?}"
        );
    }
    assert!(server.requests().is_empty());

    // A name in a listing is the drive's to check, as for WebDAV.
    let hostile = ["..", ".", "x/y", "nul\u{0}", "ctl\u{1}", long.as_str()];
    for name in hostile {
        server.add_item(json!({"name": name, "file": {}, "cTag": "\"c\"", "size": 1}));
    }
    assert_eq!(engine.list("").unwrap().len(), 1 + hostile.len());

    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("root")).unwrap();
    let drive = Drive::new(&dir.path().join("root"), Arc::new(engine)).unwrap();
    let report = drive.sync(&|_| {}).unwrap();
    assert!(report.rejected.contains(&"..".to_owned()), "{report:?}");
    assert!(report.rejected.contains(&"x/y".to_owned()), "{report:?}");
    assert!(
        report.rejected.contains(&"nul\u{0}".to_owned()),
        "{report:?}"
    );
    let entries = fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(entries, 1, "nothing is written outside the drive");
    assert!(server.writes().is_empty());
}

fn onedrive_maps_throttling_and_an_expired_token() {
    let server = GraphServer::with(&[("a.txt", "one")]);
    let engine = server.engine();

    for line in ["429 Too Many Requests", "503 Service Unavailable"] {
        server.answer(move |_| Some(respond(line, "Retry-After: 30\r\n", "")));
        assert!(
            matches!(engine.list(""), Err(EngineError::Offline)),
            "{line}"
        );
        let fetch = engine.fetch("a.txt", &mut Vec::new());
        assert!(matches!(fetch, Err(EngineError::Offline)), "{line}");
    }
    server.answer(|_| Some(respond("500 Internal Server Error", "", "")));
    assert!(matches!(engine.list(""), Err(EngineError::Other(_))));
    server.answer_normally();
    assert_eq!(engine.list("").unwrap().len(), 1);

    // The token expires: Graph answers 401, and the engine says to sign in.
    server.set_token("a-newer-token");
    assert!(is_sign_in(&engine.list("")));
    assert!(is_sign_in(&engine.revision("a.txt")));
    assert!(is_sign_in(&engine.fetch("a.txt", &mut Vec::new())));
    let requests = server.requests().len();

    // No token: nothing is sent.
    let without = server.engine_with(Box::new(|| None));
    assert!(is_sign_in(&without.list("")));
    assert_eq!(server.requests().len(), requests);

    // A new token is asked for at each request.
    let renewed = server.engine_with(Box::new(|| Some("a-newer-token".to_owned().into())));
    assert_eq!(renewed.list("").unwrap().len(), 1);
    assert_eq!(server.downloads().len(), 0);
}

fn onedrive_writes_nothing() {
    let server = GraphServer::with(&[("a.txt", "one")]);
    let engine = server.engine();
    let revision = engine.revision("a.txt").unwrap();
    let requests = server.requests().len();

    let upload = |path: &str, replaces: Option<&Revision>| {
        engine.upload(path, &mut io::Cursor::new(b"new"), 3, replaces)
    };
    assert!(matches!(
        upload("a.txt", Some(&revision)),
        Err(EngineError::Unsupported)
    ));
    assert!(matches!(
        upload("b.txt", None),
        Err(EngineError::Unsupported)
    ));
    assert!(matches!(upload("", None), Err(EngineError::Unsupported)));
    let restore = engine.restore("a.txt", "1", &revision);
    assert!(matches!(restore, Err(EngineError::Unsupported)));
    let delete = engine.delete("a.txt", &revision);
    assert!(matches!(delete, Err(EngineError::Unsupported)));

    assert_eq!(server.requests().len(), requests);
    assert!(server.writes().is_empty());
    assert_eq!(server.read("a.txt").unwrap(), "one");
    assert_eq!(server.paths(), ["a.txt"]);
}

struct Fixture {
    dir: tempfile::TempDir,
    server: GraphServer,
    drive: Drive,
}

impl Fixture {
    /// A drive with `a.txt` downloaded, and another file online only.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("root")).unwrap();
        let server = GraphServer::with(&[("a.txt", "one"), ("b.txt", "other")]);
        let drive = Drive::new(&dir.path().join("root"), Arc::new(server.engine())).unwrap();
        drive.refresh(&|_| {}).unwrap();
        drive.pin("a.txt", &|_| {}).unwrap();
        Self { dir, server, drive }
    }

    fn write(&self, path: &str, content: &str) {
        fs::write(self.drive.root().join(path), content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.drive.root().join(path)).unwrap()
    }

    fn sync(&self) -> (SyncReport, Vec<String>) {
        let copies = std::cell::RefCell::new(Vec::new());
        let report = self
            .drive
            .sync(&|event| {
                if let Event::Conflict { copy, .. } = event {
                    copies.borrow_mut().push(copy);
                }
            })
            .unwrap();
        (report, copies.into_inner())
    }
}

#[test]
fn onedrive_keeps_a_local_change() {
    let f = Fixture::new();
    assert_eq!(f.read("a.txt"), "one");
    assert_eq!(f.drive.state("a.txt").unwrap(), ItemState::Synced);
    assert_eq!(f.drive.state("b.txt").unwrap(), ItemState::OnlineOnly);

    // The server's file is as last synced: the change stays at its path and
    // shows as an error, and is tried again.
    f.write("a.txt", "mine");
    for _ in 0..2 {
        let (report, copies) = f.sync();
        assert!(copies.is_empty(), "{copies:?}");
        let failed: Vec<_> = report
            .failed
            .iter()
            .map(|(path, _)| path.as_str())
            .collect();
        assert_eq!(failed, ["a.txt"], "{report:?}");
        assert!(matches!(
            report.failed[0].1,
            DriveError::Engine(EngineError::Unsupported)
        ));
        assert_eq!(f.read("a.txt"), "mine");
        assert_eq!(f.drive.state("a.txt").unwrap(), ItemState::Error);
    }
    assert_eq!(f.server.read("a.txt").unwrap(), "one");

    // The server has another version: its version takes the path, and the
    // local one is a copy that stays here, which also shows as an error.
    f.server.write("a.txt", "theirs");
    let (report, copies) = f.sync();
    assert_eq!(copies, ["a (conflicted copy).txt"]);
    assert_eq!(f.read("a.txt"), "theirs");
    assert_eq!(f.read("a (conflicted copy).txt"), "mine");
    assert_eq!(f.drive.state("a.txt").unwrap(), ItemState::Synced);
    assert!(report.failed.is_empty(), "{report:?}");

    // The next sync tries to upload the copy, which is refused too.
    let (report, copies) = f.sync();
    assert!(copies.is_empty(), "{copies:?}");
    let copy = f.drive.state("a (conflicted copy).txt").unwrap();
    assert_eq!(copy, ItemState::Error, "{report:?}");
    let failed: Vec<_> = report
        .failed
        .iter()
        .map(|(path, _)| path.as_str())
        .collect();
    assert_eq!(failed, ["a (conflicted copy).txt"], "{report:?}");

    // Nothing was ever written to the server.
    assert!(f.server.writes().is_empty());
    assert_eq!(f.server.read("a.txt").unwrap(), "theirs");
    assert_eq!(f.server.paths(), ["a.txt", "b.txt"]);
    assert_eq!(fs::read_dir(f.dir.path()).unwrap().count(), 1);
}

fn step(what: &'static str, status: u16) -> Step {
    Step { what, status }
}

fn measured(case: Case, steps: &[Step], remained: Option<&str>) -> Measurement {
    Measurement {
        case,
        steps: steps.to_vec(),
        remained: remained.map(str::to_owned),
    }
}

fn probe_of(server: &GraphServer) -> Probe {
    Probe::new(&server.url(), Box::new(|| Some(TOKEN.to_owned().into()))).unwrap()
}

#[test]
fn onedrive_probe_reports_each_status() {
    const OTHER: &str = "changed by another device";
    const SESSION: &str = "written through the upload session";
    let the_same = |report: &[Measurement]| {
        assert_eq!(
            report[0],
            measured(
                Case::StaleSession,
                &[step("create session", 412)],
                Some(OTHER)
            )
        );
        assert_eq!(
            report[3],
            measured(
                Case::EmptyPutWithStaleMatch,
                &[step("PUT of no bytes", 412)],
                Some(OTHER)
            )
        );
        assert_eq!(
            report[4],
            measured(
                Case::EmptyFileUnderTakenName,
                &[step("PUT of no bytes", 409)],
                Some("original")
            )
        );
    };

    // A server that refuses every condition: each case changes nothing.
    let server = GraphServer::with(&[("keep.txt", "kept")]);
    let report = probe_of(&server).run("scratch/probe").unwrap();
    assert_eq!(report.len(), 5);
    the_same(&report);
    assert_eq!(
        report[1],
        measured(
            Case::ChangeDuringSession,
            &[step("create session", 200), step("last fragment", 412)],
            Some(OTHER)
        )
    );
    assert_eq!(
        report[2],
        measured(
            Case::ChangeDuringDeferredSession,
            &[
                step("create session", 200),
                step("last fragment", 202),
                step("commit", 412)
            ],
            Some(OTHER)
        )
    );

    // Only the scratch folder is written to.
    assert_eq!(server.read("keep.txt").as_deref(), Some("kept"));
    assert!(server
        .paths()
        .iter()
        .all(|path| path == "keep.txt" || path.starts_with("scratch/probe/probe-")));

    // A server that lets a session overwrite a changed file: the report says
    // so, with the content that remained.
    let server = GraphServer::with(&[]);
    server.sessions_overwrite_changes();
    let report = probe_of(&server).run("scratch").unwrap();
    the_same(&report);
    assert_eq!(
        report[1].steps,
        [step("create session", 200), step("last fragment", 200)]
    );
    assert_eq!(report[1].remained.as_deref(), Some(SESSION));
    assert_eq!(
        report[2].steps,
        [
            step("create session", 200),
            step("last fragment", 202),
            step("commit", 200)
        ]
    );
    assert_eq!(report[2].remained.as_deref(), Some(SESSION));
    let text: Vec<_> = report.iter().map(ToString::to_string).collect();
    assert!(text[2].contains("commit -> 200") && text[2].contains(SESSION));

    // The token goes to Graph only: not to the upload address, and it is in
    // no report.
    let bearer = Some(format!("Bearer {TOKEN}"));
    assert!(server.requests().iter().all(|r| r.authorization == bearer));
    assert!(server.downloads().iter().all(|r| r.authorization.is_none()));
    assert!(server.downloads().iter().any(|r| r.method == "PUT"));
    assert!(!format!("{report:?}{text:?}").contains(TOKEN));

    // Only a folder below the root is written to.
    let server = GraphServer::with(&[]);
    let probe = probe_of(&server);
    for scratch in ["", "a/../b", "a//b", "./a"] {
        let refused = probe.run(scratch).unwrap_err();
        assert!(matches!(refused, EngineError::Other(_)), "{scratch:?}");
    }
    assert!(server.requests().is_empty());

    // No token, or a refused one, fails without saying it.
    let tokenless = Probe::new(&server.url(), Box::new(|| None)).unwrap();
    assert!(is_sign_in(&tokenless.run("scratch").map(|_| ())));
    server.set_token("another-token");
    let error = probe.run("scratch").unwrap_err();
    assert!(!format!("{error:?}{error}").contains(TOKEN));
    assert!(server.paths().is_empty());

    // A session made without a usable upload address is an error, not a case
    // that ends early; nothing is sent to an unsafe address.
    for body in [
        r#"{}"#,
        r#"{"uploadUrl":"not a url"}"#,
        r#"{"uploadUrl":"http://graph.example/upload/1"}"#,
    ] {
        let server = GraphServer::with(&[]);
        server.answer(move |seen| {
            seen.target
                .ends_with("createUploadSession")
                .then(|| respond("200 OK", "", body))
        });
        let error = probe_of(&server).run("scratch").unwrap_err();
        assert!(matches!(error, EngineError::Other(_)), "{body}");
        assert!(server.downloads().is_empty(), "{body}");
    }

    // Plain http only to a loopback address, as for the engine.
    let remote = Probe::new("http://graph.example/v1.0", Box::new(|| None));
    assert!(remote.is_err());
}
