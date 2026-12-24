//! The service's `org.gnome.Shell.SearchProvider2` on a private bus
//! (#1978), over the WebDAV test server and, for one test, the
//! stand-in for GOA. It has not been tested against a real Nextcloud.

mod support;

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use support::bus::{call, connect, Bus};
use support::goa::{Account, Goa};
use support::wait_until;
use support::webdav::{entry, multistatus, status, DavServer, COLLECTION, DAV_ROOT};
use tuna_clouddrive::accounts;
use tuna_clouddrive::drive::Drive;
use tuna_clouddrive::engine::{Engine, EngineError, RemoteItem, Revision, SearchHit, Version};
use tuna_clouddrive::service::{self, Folder};
use zbus::zvariant::DynamicType;
use zbus::{Connection, OwnedObjectPath, OwnedVariant};

const PROVIDER: &str = "/org/tuna/CloudDrive/SearchProvider";
/// The shell's `CALL_TIMEOUT_MS`.
const SHELL_DEADLINE: Duration = Duration::from_millis(5000);

fn provider<B, R>(client: &Connection, method: &str, body: &B) -> R
where
    B: zbus::export::serde::Serialize + DynamicType,
    R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    let reply = zbus::block_on(client.call_method(
        Some("org.tuna.CloudDrive"),
        PROVIDER,
        Some("org.gnome.Shell.SearchProvider2"),
        method,
        body,
    ))
    .unwrap();
    reply.body().deserialize().unwrap()
}

fn search(client: &Connection, terms: &[&str]) -> Vec<String> {
    provider(client, "GetInitialResultSet", &(terms,))
}

/// Name and description of each result.
fn metas(client: &Connection, ids: &[String]) -> Vec<(String, String)> {
    let metas: Vec<HashMap<String, OwnedVariant>> = provider(client, "GetResultMetas", &(ids,));
    let text = |meta: &HashMap<String, OwnedVariant>, key: &str| {
        String::try_from(meta[key].try_clone().unwrap()).unwrap()
    };
    let each = metas.iter();
    each.map(|meta| (text(meta, "name"), text(meta, "description")))
        .collect()
}

/// A service with a folder for each engine, under the given names.
struct Served {
    client: Connection,
    roots: Vec<String>,
    _service: Connection,
    bus: Bus,
    _dir: tempfile::TempDir,
}

impl Served {
    fn new(engines: Vec<(&str, Arc<dyn Engine>)>) -> Self {
        let bus = Bus::start();
        let dir = tempfile::tempdir().unwrap();
        let mut roots = Vec::new();
        let folders = engines.into_iter().map(|(name, engine)| {
            let root = dir.path().join(name);
            fs::create_dir(&root).unwrap();
            let drive = Drive::new(&root, engine).unwrap();
            roots.push(drive.root().to_str().unwrap().to_owned());
            Folder::new(name, drive)
        });
        let builder = service::serve(connect(&bus.address), folders.collect());
        let service = zbus::block_on(builder.build()).unwrap();
        Self {
            client: zbus::block_on(connect(&bus.address).build()).unwrap(),
            roots,
            _service: service,
            bus,
            _dir: dir,
        }
    }

    fn over(server: &DavServer) -> Self {
        Self::new(vec![("Nextcloud", Arc::new(server.account_engine()))])
    }
}

fn searches(server: &DavServer) -> usize {
    let requests = server.requests();
    requests.iter().filter(|r| r.starts_with("SEARCH")).count()
}

#[test]
fn a_cloud_search_returns_matching_files_labelled_with_the_drive() {
    let first = DavServer::with(&[("docs/Report 2026.odt", "a"), ("other.txt", "b")]);
    let second = DavServer::with(&[("report.pdf", "c")]);
    let served = Served::new(vec![
        ("Nextcloud", Arc::new(first.account_engine())),
        ("Nextcloud 2", Arc::new(second.engine())),
    ]);
    let ids = search(&served.client, &["repo"]);
    let [one, two] = [
        format!("{}/docs/Report 2026.odt", served.roots[0]),
        format!("{}/report.pdf", served.roots[1]),
    ];
    assert_eq!(ids, [one, two]);
    assert_eq!(
        metas(&served.client, &ids),
        [
            ("Report 2026.odt".to_owned(), "Nextcloud".to_owned()),
            ("report.pdf".to_owned(), "Nextcloud 2".to_owned()),
        ]
    );
    let again: Vec<String> = provider(
        &served.client,
        "GetSubsearchResultSet",
        &(&ids, &["report", "2026"][..]),
    );
    assert_eq!(again, ids[..1]);
    // Each word may be anywhere in the name.
    assert_eq!(search(&served.client, &["2026", "report"]), ids[..1]);
    assert_eq!(search(&served.client, &["report", "absent"]), [""; 0]);
    // Nothing is downloaded or changed.
    for request in first.requests().iter().chain(&second.requests()) {
        assert!(
            request.starts_with("SEARCH") || request.starts_with("PROPFIND"),
            "{request}"
        );
    }
}

#[test]
fn the_drives_take_turns_and_each_is_capped() {
    let names: Vec<String> = (0..9).map(|i| format!("note{i}.txt")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "x")).collect();
    let first = DavServer::with(&files);
    let second = DavServer::with(&[("note.md", "x")]);
    let served = Served::new(vec![
        ("A", Arc::new(first.account_engine())),
        ("B", Arc::new(second.account_engine())),
    ]);
    let ids = search(&served.client, &["note"]);
    assert_eq!(ids.len(), 6, "{ids:?}");
    // The shell shows only the first few.
    assert_eq!(ids[1], format!("{}/note.md", served.roots[1]));
}

#[test]
fn xml_and_wildcard_characters_in_a_cloud_search_stay_literal() {
    let server = DavServer::with(&[
        ("a<b>&\"c.txt", "1"),
        ("100%_done\\.txt", "2"),
        ("100 percent done.txt", "3"),
    ]);
    let served = Served::over(&server);
    let found = |query: &str| -> Vec<String> {
        let ids = search(&served.client, &[query]);
        let root = format!("{}/", served.roots[0]);
        ids.iter()
            .map(|id| id.strip_prefix(&root).unwrap().to_owned())
            .collect()
    };
    assert_eq!(found("a<b>&\"c"), ["a<b>&\"c.txt"]);
    assert_eq!(found("0%_d"), ["100%_done\\.txt"]);
    assert_eq!(found("done\\."), ["100%_done\\.txt"]);
    assert_eq!(found("%%%"), [""; 0]);
    assert_eq!(found("___"), [""; 0]);
    assert_eq!(found("</d:literal>"), [""; 0]);
}

#[test]
fn a_cloud_result_outside_the_drive_is_dropped() {
    let server = DavServer::with(&[]);
    server.answer(|request| {
        if request.method != "SEARCH" {
            return None;
        }
        let entries: String = [
            format!("{DAV_ROOT}files/bob/secret.txt"),
            "/elsewhere/secret.txt".to_owned(),
            format!("{COLLECTION}/%2E%2E/secret.txt"),
            format!("{COLLECTION}/a%2Fsecret.txt"),
            format!("{COLLECTION}/secret%0A.txt"),
            format!("{COLLECTION}/inside-secret.txt"),
        ]
        .iter()
        .map(|href| entry(href, "<d:resourcetype/>"))
        .collect();
        Some(multistatus(&entries))
    });
    let served = Served::over(&server);
    assert_eq!(
        search(&served.client, &["secret"]),
        [format!("{}/inside-secret.txt", served.roots[0])]
    );
}

/// The engine's own checks, which the service's would otherwise hide.
#[test]
fn the_webdav_engine_finds_only_files_below_the_drive_and_no_more_than_asked() {
    let server = DavServer::with(&[]);
    server.answer(|request| {
        if request.method != "SEARCH" {
            return None;
        }
        let file = |name: &str| entry(&format!("{COLLECTION}/{name}"), "<d:resourcetype/>");
        let folder = entry(
            &format!("{COLLECTION}/folder"),
            "<d:resourcetype><d:collection/></d:resourcetype>",
        );
        let entries = [
            folder,
            file("%2E/dot"),
            file("%2E%2E/dots"),
            file("a%2Fslash"),
            file("one"),
            file("two"),
            file("three"),
        ];
        Some(multistatus(&entries.concat()))
    });
    let hits = server.account_engine().search("any", 2, &|| true).unwrap();
    let paths: Vec<&str> = hits.iter().map(|hit| hit.path.as_str()).collect();
    assert_eq!(paths, ["one", "two"]);
}

#[test]
fn the_webdav_engine_sends_no_search_without_a_word_it_can_send() {
    let server = DavServer::with(&[("plan.txt", "x")]);
    let engine = server.account_engine();
    // Without a word every file would match, and XML cannot hold the others.
    for query in ["", "  ", "pl\u{1}an", "plan \u{ffff}"] {
        assert_eq!(engine.search(query, 5, &|| true).unwrap(), []);
    }
    assert_eq!(server.requests(), [""; 0]);
}

#[test]
fn a_webdav_server_without_search_is_told_apart() {
    for answer in [
        "404 Not Found",
        "405 Method Not Allowed",
        "501 Not Implemented",
    ] {
        let server = DavServer::with(&[]);
        server.answer(move |request| (request.method == "SEARCH").then(|| status(answer)));
        let found = server.account_engine().search("plan", 5, &|| true);
        assert!(matches!(found, Err(EngineError::Unsupported)), "{found:?}");
    }
}

/// Else a search would hold one of the drive's few turns for much longer than
/// anybody waits for it.
#[test]
fn the_webdav_engine_gives_up_a_search_on_a_stuck_server() {
    for method in ["PROPFIND", "SEARCH"] {
        let server = DavServer::with(&[("plan.txt", "x")]);
        let (_arrival, _release) = hold(&server, method);
        let started = Instant::now();
        let found = server.account_engine().search("plan", 5, &|| true);
        assert!(started.elapsed() < SHELL_DEADLINE - Duration::from_secs(1));
        assert!(found.is_err(), "{method}: {found:?}");
    }
}

/// A file's path comes from the engine, which has it from a server.
#[test]
fn the_service_checks_and_caps_what_an_engine_finds() {
    let engine = Fake {
        asked: Arc::default(),
        stuck: |_| false,
        found: |_| {
            let unsafe_paths = ["../up", "/absolute", "a/../../up", "line\nbreak", ""];
            let safe = (0..9).map(|number| format!("{number}.txt"));
            let paths = unsafe_paths.into_iter().map(str::to_owned).chain(safe);
            paths.collect()
        },
        release: Release::default(),
    };
    let served = Served::new(vec![("Fake", Arc::new(engine))]);
    let expected: Vec<String> = (0..5)
        .map(|number| format!("{}/{number}.txt", served.roots[0]))
        .collect();
    assert_eq!(search(&served.client, &["any"]), expected);
}

#[test]
fn a_stuck_server_neither_delays_a_cloud_search_nor_hides_other_drives() {
    let stuck = DavServer::with(&[("plan.txt", "x")]);
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = asked.clone();
    stuck.answer(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_secs(60));
        Some(status("500 Internal Server Error"))
    });
    let failing = DavServer::with(&[]);
    failing.answer(|_| Some(status("500 Internal Server Error")));
    let fine = DavServer::with(&[("plan.md", "x")]);
    let served = Served::new(vec![
        ("Stuck", Arc::new(stuck.account_engine())),
        ("Failing", Arc::new(failing.account_engine())),
        ("Fine", Arc::new(fine.account_engine())),
    ]);
    for query in ["pla", "plan"] {
        let started = Instant::now();
        let ids = search(&served.client, &[query]);
        assert!(started.elapsed() < SHELL_DEADLINE - Duration::from_secs(1));
        assert_eq!(ids, [format!("{}/plan.md", served.roots[2])]);
    }
}

/// Searches for the queries that `stuck` names do not end until the test says
/// so. The others find what `found` names, however many were asked for.
struct Fake {
    asked: Arc<Mutex<Vec<String>>>,
    stuck: fn(&str) -> bool,
    found: fn(&str) -> Vec<String>,
    release: Release,
}

/// Set to true to end the stuck searches.
type Release = Arc<(Mutex<bool>, Condvar)>;

fn end_the_stuck_searches((released, changed): &(Mutex<bool>, Condvar)) {
    *released.lock().unwrap() = true;
    changed.notify_all();
}

impl Engine for Fake {
    fn list(&self, _: &str) -> Result<Vec<RemoteItem>, EngineError> {
        Ok(Vec::new())
    }

    fn search(
        &self,
        query: &str,
        _: usize,
        _: &dyn Fn() -> bool,
    ) -> Result<Vec<SearchHit>, EngineError> {
        self.asked.lock().unwrap().push(query.to_owned());
        if (self.stuck)(query) {
            let (released, changed) = &*self.release;
            let released = released.lock().unwrap();
            let waited = changed.wait_timeout_while(released, SHELL_DEADLINE, |done| !*done);
            drop(waited.unwrap());
            return Ok(Vec::new());
        }
        let hit = |path: String| SearchHit {
            name: path.clone(),
            path,
        };
        Ok((self.found)(query).into_iter().map(hit).collect())
    }

    fn revision(&self, _: &str) -> Result<Revision, EngineError> {
        Err(EngineError::Unsupported)
    }

    fn fetch(&self, _: &str, _: &mut dyn Write) -> Result<Revision, EngineError> {
        Err(EngineError::Unsupported)
    }

    fn upload(
        &self,
        _: &str,
        _: &mut dyn Read,
        _: u64,
        _: Option<&Revision>,
    ) -> Result<Revision, EngineError> {
        Err(EngineError::Unsupported)
    }

    fn web_url(&self, _: &str) -> Result<Option<String>, EngineError> {
        Ok(None)
    }

    fn versions(&self, _: &str) -> Result<Option<Vec<Version>>, EngineError> {
        Ok(None)
    }

    fn restore(&self, _: &str, _: &str, _: &Revision) -> Result<Option<()>, EngineError> {
        Ok(None)
    }

    fn delete(&self, _: &str, _: &Revision) -> Result<(), EngineError> {
        Err(EngineError::Unsupported)
    }
}

#[test]
fn typing_does_not_pile_up_searches_on_a_stuck_drive() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let release = Release::default();
    let engine = Fake {
        asked: asked.clone(),
        stuck: |query| query.starts_with("pla"),
        found: |query| vec![format!("{query}.txt")],
        release: release.clone(),
    };
    let served = Served::new(vec![("Slow", Arc::new(engine))]);
    std::thread::scope(|scope| {
        for query in ["pla", "plan", "plane", "planet", "planets"] {
            scope.spawn(|| assert_eq!(search(&served.client, &[query]), [""; 0]));
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    assert_eq!(*asked.lock().unwrap(), ["pla", "plan", "plane"]);
    // Once they end, the next search is sent.
    end_the_stuck_searches(&release);
    // The one that waited was given up at its deadline: nobody awaits it.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(*asked.lock().unwrap(), ["pla", "plan", "plane"]);
    wait_until("another search", || {
        search(&served.client, &["later"]);
        asked.lock().unwrap().iter().any(|query| query == "later")
    });
}

#[test]
fn the_last_query_typed_does_not_wait_for_a_slow_older_one() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let release = Release::default();
    let engine = Fake {
        asked: asked.clone(),
        stuck: |query| query == "pla",
        found: |query| vec![format!("{query}.txt")],
        release: release.clone(),
    };
    let served = Served::new(vec![("Slow", Arc::new(engine))]);
    std::thread::scope(|scope| {
        scope.spawn(|| search(&served.client, &["pla"]));
        wait_until("the first search", || !asked.lock().unwrap().is_empty());
        assert_eq!(
            search(&served.client, &["plan"]),
            [format!("{}/plan.txt", served.roots[0])]
        );
        end_the_stuck_searches(&release);
    });
}

#[test]
fn a_short_cloud_search_sends_no_request() {
    let server = DavServer::with(&[("ab.txt", "x")]);
    let served = Served::over(&server);
    for terms in [
        &["ab"][..],
        &["é€"],
        &[""],
        &[],
        &["a", ""],
        &["", "", "", ""],
        &["a", "", ""],
    ] {
        assert_eq!(search(&served.client, terms), [""; 0]);
    }
    assert_eq!(server.requests(), [""; 0]);
    // Three characters, with the space.
    search(&served.client, &["a", "b"]);
    assert_eq!(searches(&server), 1);
}

#[test]
fn a_server_that_is_not_nextcloud_is_not_searched() {
    let server = DavServer::with(&[("plan.txt", "x")]);
    let address = server
        .url()
        .replace("/remote.php/dav/files/alice-id", "/dav");
    let engine = tuna_clouddrive::webdav::WebDav::new(&address, "alice", "pw").unwrap();
    let served = Served::new(vec![("Plain", Arc::new(engine))]);
    assert_eq!(search(&served.client, &["plan"]), [""; 0]);
    assert_eq!(server.requests(), [""; 0]);
}

/// A service that follows the stand-in for GOA, where `account_1` has Files on
/// and `account_2`, if there is one, has it off.
struct Followed {
    client: Connection,
    goa: Goa,
    _following: accounts::Following,
    _service: Connection,
    _bus: Bus,
    _dir: tempfile::TempDir,
}

impl Followed {
    fn new(on: &DavServer, off: Option<&DavServer>) -> Self {
        let bus = Bus::start();
        let mut accounts = vec![Account::nextcloud("account_1", on)];
        accounts.extend(off.map(|off| Account::nextcloud("account_2", off)));
        let goa = Goa::start(&bus.address, &accounts);
        if off.is_some() {
            goa.switch_files("account_2", false);
        }
        let dir = tempfile::tempdir().unwrap();
        let (home, state) = (dir.path().join("home"), dir.path().join("state"));
        fs::create_dir(&home).unwrap();
        fs::create_dir(&state).unwrap();
        let client = zbus::block_on(connect(&bus.address).build()).unwrap();
        let builder = service::serve(connect(&bus.address), Vec::new());
        let service = zbus::block_on(builder.build()).unwrap();
        let settle = Duration::from_millis(20);
        let following = accounts::follow(&service, &home, &state, settle);
        let followed = Self {
            client,
            goa,
            _following: zbus::block_on(following).unwrap(),
            _service: service,
            _bus: bus,
            _dir: dir,
        };
        wait_until("the folder", || followed.folders() == 1);
        followed
    }

    fn folders(&self) -> usize {
        let folders = call::<_, Vec<(String, String)>>(&self.client, "ListFolders", &());
        folders.unwrap().len()
    }

    fn switch_files_off(&self) {
        self.goa.switch_files("account_1", false);
        wait_until("no folder", || self.folders() == 0);
    }
}

#[test]
fn an_account_with_files_off_is_not_searched() {
    let on = DavServer::with(&[("plan.txt", "x")]);
    let off = DavServer::with(&[("plan.md", "x")]);
    let followed = Followed::new(&on, Some(&off));

    assert_eq!(search(&followed.client, &["plan"]).len(), 1);
    assert_eq!(off.requests(), [""; 0]);

    let ids = search(&followed.client, &["plan"]);
    followed.switch_files_off();
    let before = on.requests();
    assert_eq!(search(&followed.client, &["plan"]), [""; 0]);
    // Nor for a result that is still shown.
    assert_eq!(metas(&followed.client, &ids), []);
    let () = provider(
        &followed.client,
        "ActivateResult",
        &(&ids[0], &["plan"][..], 0_u32),
    );
    assert_eq!(on.requests(), before);
    assert_eq!(off.requests(), [""; 0]);
}

/// Holds the first `method` request until the returned sender is dropped, and
/// tells when it has arrived. The server answers one request at a time, so the
/// later ones wait too.
fn hold(server: &DavServer, method: &'static str) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (arrived, arrival) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let mut held = false;
    server.answer(move |request| {
        if request.method == method && !std::mem::replace(&mut held, true) {
            let _ = arrived.send(());
            let _ = released.recv_timeout(SHELL_DEADLINE);
        }
        None
    });
    (arrival, release)
}

#[test]
fn a_waiting_search_is_not_sent_once_files_is_switched_off() {
    let server = DavServer::with(&[("plan.txt", "x")]);
    let followed = Followed::new(&server, None);
    let (arrival, release) = hold(&server, "SEARCH");
    std::thread::scope(|scope| {
        // The last one has to wait for one of the others.
        for query in ["pla", "plan", "plan.", "plan.t"] {
            scope.spawn(|| search(&followed.client, &[query]));
            std::thread::sleep(Duration::from_millis(100));
        }
        arrival.recv_timeout(SHELL_DEADLINE).unwrap();
        followed.switch_files_off();
        drop(release);
    });
    // Time for a request that should not come.
    std::thread::sleep(Duration::from_millis(500));
    // Only the one that was already there.
    assert_eq!(searches(&server), 1, "{:?}", server.requests());
    // The three that were running had already asked for the user id. The one
    // that waited does not even do that.
    assert_eq!(server.requests().len(), 4, "{:?}", server.requests());
}

#[test]
fn files_switched_off_while_the_user_id_is_asked_for_stops_the_search() {
    let server = DavServer::with(&[("plan.txt", "x")]);
    let followed = Followed::new(&server, None);
    let (arrival, release) = hold(&server, "PROPFIND");
    std::thread::scope(|scope| {
        let found = scope.spawn(|| search(&followed.client, &["plan"]));
        arrival.recv_timeout(SHELL_DEADLINE).unwrap();
        followed.switch_files_off();
        drop(release);
        assert_eq!(found.join().unwrap(), [""; 0]);
    });
    assert_eq!(searches(&server), 0, "{:?}", server.requests());
}

/// A stand-in for the desktop portal, which opens addresses.
struct OpenUri(Arc<Mutex<Vec<String>>>);

#[zbus::interface(name = "org.freedesktop.portal.OpenURI")]
impl OpenUri {
    #[zbus(name = "OpenURI")]
    fn open_uri(
        &self,
        _parent: String,
        uri: String,
        _options: HashMap<String, OwnedVariant>,
    ) -> OwnedObjectPath {
        self.0.lock().unwrap().push(uri);
        OwnedObjectPath::try_from("/request").unwrap()
    }
}

#[test]
fn activating_a_cloud_result_opens_its_web_page_and_downloads_nothing() {
    let server = DavServer::with(&[("plan.txt", "x")]);
    server.set_file_id("42");
    // The engine's test server is http, and only https is opened.
    let engine = support::Https(server.account_engine());
    let served = Served::new(vec![("Nextcloud", Arc::new(engine))]);
    let opened = Arc::new(Mutex::new(Vec::new()));
    let builder = connect(&served.bus.address)
        .serve_at("/org/freedesktop/portal/desktop", OpenUri(opened.clone()))
        .name("org.freedesktop.portal.Desktop");
    let _portal = zbus::block_on(builder.build()).unwrap();

    let ids = search(&served.client, &["plan"]);
    let activate = |id: &str| {
        let () = provider(
            &served.client,
            "ActivateResult",
            &(id, &["plan"][..], 0_u32),
        );
    };
    activate("/not/a/drive/plan.txt");
    activate(&format!("{}/missing.txt", served.roots[0]));
    activate(&ids[0]);
    let () = provider(&served.client, "LaunchSearch", &(&["plan"][..], 0_u32));
    wait_until("the page", || !opened.lock().unwrap().is_empty());
    let page = server.account_url().replace("http:", "https:");
    let page = page.replace("remote.php/webdav", "index.php/f/42");
    assert_eq!(*opened.lock().unwrap(), [page]);
    assert!(!server.requests().iter().any(|r| r.starts_with("GET")));
    assert!(!std::path::Path::new(&ids[0]).exists());
}
