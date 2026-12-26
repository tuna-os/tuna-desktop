//! The read-only mount of a drive (G-CLOUDDRIVE-MOUNT), over the mock remote.
//! These tests make real FUSE mounts, which need /dev/fuse and fusermount3, so
//! a plain `cargo test` leaves them out. Run them with
//! `cargo test -p tuna-clouddrive --features mount-tests --test mount`.
//! Dropping the [`Mounted`] unmounts, also when a test fails, and every access
//! through the mount has a time limit.

mod support;

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use support::bus::{call, connect, Bus};
use support::goa::{Account, Goa};
use support::webdav::DavServer;
use support::{give_it_time, wait_until, MockRemote, FAST};
use tuna_clouddrive::accounts;
use tuna_clouddrive::drive::Drive;
use tuna_clouddrive::guard::{Guard, Limit, Readers};
use tuna_clouddrive::mount::{mount, mount_guarded, Mounted};
use tuna_clouddrive::service;

const ENETUNREACH: i32 = 101;
const EROFS: i32 = 30;
const EIO: i32 = 5;
const EAGAIN: i32 = 11;

struct Fixture {
    // First, so that it is unmounted before the folders go.
    mounted: Option<Mounted>,
    drive: Arc<Drive>,
    remote: Arc<MockRemote>,
    public: PathBuf,
    content: PathBuf,
    _dir: tempfile::TempDir,
}

fn fixture(remote: Arc<MockRemote>) -> Fixture {
    fixture_with(remote, mount)
}

/// A mount with its own guard, which counts the notifications in `told`.
fn guarded(
    remote: Arc<MockRemote>,
    limit: Limit,
    readers: Readers,
    told: &Arc<AtomicUsize>,
) -> Fixture {
    let told = told.clone();
    let guard = Arc::new(Guard::new(limit, readers, move || {
        told.fetch_add(1, Ordering::Relaxed);
    }));
    fixture_with(remote, |drive| mount_guarded(drive, guard))
}

fn fixture_with(
    remote: Arc<MockRemote>,
    mount: impl FnOnce(Arc<Drive>) -> io::Result<Mounted>,
) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (public, content) = (base.join("public"), base.join("content"));
    fs::create_dir(&public).unwrap();
    fs::create_dir(&content).unwrap();
    let store = base.join("store.json");
    let drive = Drive::with_content_folder(&public, &content, remote.clone(), &store, "mock");
    let drive = Arc::new(drive.unwrap());
    drive.refresh(&|_| {}).unwrap();
    let mounted = mount(drive.clone()).expect("mounting needs /dev/fuse and fusermount3");
    Fixture {
        mounted: Some(mounted),
        drive,
        remote,
        public,
        content,
        _dir: dir,
    }
}

impl Fixture {
    /// Drops the mount and the drive, then opens and mounts them again
    /// without a listing, as a new start of the service does.
    fn restart(self, between: impl FnOnce(&Path)) -> Self {
        let Fixture {
            mounted,
            drive,
            remote,
            public,
            content,
            _dir,
        } = self;
        drop(mounted);
        // The thread for downloads may hold the drive a moment longer.
        let started = std::time::Instant::now();
        while Arc::strong_count(&drive) > 1 {
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(drive);
        let base = public.parent().unwrap().to_owned();
        between(&base);
        let store = base.join("store.json");
        let drive = Drive::with_content_folder(&public, &content, remote.clone(), &store, "mock");
        let drive = Arc::new(drive.unwrap());
        let mounted = mount(drive.clone()).unwrap();
        Fixture {
            mounted: Some(mounted),
            drive,
            remote,
            public,
            content,
            _dir,
        }
    }
}

fn inode(path: PathBuf) -> u64 {
    std::os::unix::fs::MetadataExt::ino(&stat(path).unwrap())
}

/// Runs an access through the mount, failing rather than hanging.
fn bounded<R: Send + 'static>(access: impl FnOnce() -> R + Send + 'static) -> R {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || done.send(access()));
    result
        .recv_timeout(Duration::from_secs(20))
        .expect("the mount did not answer in time")
}

fn names(folder: PathBuf) -> Vec<String> {
    bounded(move || {
        let entries = fs::read_dir(folder).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    })
}

fn read(path: PathBuf) -> io::Result<String> {
    bounded(move || fs::read_to_string(path))
}

fn stat(path: PathBuf) -> io::Result<fs::Metadata> {
    bounded(move || fs::metadata(path))
}

/// Every name below `folder`, on disk.
fn tree(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(tree(&path));
        }
        found.push(path);
    }
    found
}

#[test]
fn mount_listing_and_stat_download_nothing() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("docs/b.txt", "three")]);
    let mut fixture = fixture(remote);
    let public = fixture.public.clone();
    assert_eq!(names(public.clone()), [".nomedia", "a.txt", "docs"]);
    assert_eq!(names(public.join("docs")), ["b.txt"]);
    let file = stat(public.join("docs/b.txt")).unwrap();
    assert_eq!(file.len(), 5);
    let modified = file.modified().unwrap();
    let since = modified.duration_since(std::time::UNIX_EPOCH).unwrap();
    assert_eq!(since.as_secs(), 1_700_000_002);
    assert!(stat(public.join("docs")).unwrap().is_dir());
    let missing = stat(public.join("no")).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    // The empty file of the mount only, which no sync uploads.
    assert_eq!(read(public.join(".nomedia")).unwrap(), "");
    fixture.drive.sync(&|_| {}).unwrap();
    assert_eq!(fixture.remote.paths(), ["a.txt", "docs/b.txt"]);
    assert_eq!(fixture.remote.fetches(), 0);
    assert!(tree(&fixture.content).is_empty());

    // Dropping the handle unmounts.
    fixture.mounted = None;
    assert!(tree(&public).is_empty());
}

#[test]
fn mount_open_downloads_the_whole_file() {
    let remote = MockRemote::with(&[("docs/b.txt", "three")]);
    let fixture = fixture(remote);
    let path = fixture.public.join("docs/b.txt");
    let before = stat(path.clone()).unwrap();
    // The download has what the remote has now, not what was listed.
    fixture
        .remote
        .write("docs/b.txt", "longer than it was listed");
    assert_eq!(read(path.clone()).unwrap(), "longer than it was listed");
    assert_eq!(fixture.remote.fetches(), 1);
    let content = fs::read_to_string(fixture.content.join("docs/b.txt")).unwrap();
    assert_eq!(content, "longer than it was listed");
    let after = stat(path.clone()).unwrap();
    assert_eq!(after.len(), 25);
    assert_eq!(
        std::os::unix::fs::MetadataExt::ino(&after),
        std::os::unix::fs::MetadataExt::ino(&before)
    );
    assert_eq!(read(path).unwrap(), "longer than it was listed");
    assert_eq!(fixture.remote.fetches(), 1);
}

#[test]
fn mount_open_offline_fails_and_creates_nothing() {
    let remote = MockRemote::with(&[("docs/b.txt", "three")]);
    let fixture = fixture(remote);
    fixture.remote.set_offline(true);
    let error = read(fixture.public.join("docs/b.txt")).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(ENETUNREACH), "{error}");
    assert!(tree(&fixture.content).is_empty());
    assert_eq!(stat(fixture.public.join("docs/b.txt")).unwrap().len(), 5);
}

#[test]
fn mount_refuses_writes() {
    let remote = MockRemote::with(&[("online.txt", "one"), ("docs/kept.txt", "two")]);
    let fixture = fixture(remote);
    fixture.drive.pin("docs/kept.txt", &|_| {}).unwrap();
    let public = fixture.public.clone();
    let refused = bounded(move || {
        let mode = fs::Permissions::from_mode(0o777);
        let append = |path| {
            fs::OpenOptions::new()
                .append(true)
                .open(path)
                .and_then(|mut file| file.write_all(b"x"))
        };
        [
            ("write online", append(public.join("online.txt"))),
            ("write local", append(public.join("docs/kept.txt"))),
            ("truncate", fs::write(public.join("docs/kept.txt"), "")),
            ("create", fs::write(public.join("new.txt"), "new")),
            ("mkdir", fs::create_dir(public.join("folder"))),
            ("unlink", fs::remove_file(public.join("docs/kept.txt"))),
            ("rmdir", fs::remove_dir(public.join("docs"))),
            (
                "rename",
                fs::rename(public.join("docs/kept.txt"), public.join("moved")),
            ),
            (
                "link",
                fs::hard_link(public.join("docs/kept.txt"), public.join("linked")),
            ),
            (
                "symlink",
                std::os::unix::fs::symlink("online.txt", public.join("symlink")),
            ),
            (
                "chmod",
                fs::set_permissions(public.join("docs/kept.txt"), mode),
            ),
        ]
        .map(|(what, result)| (what, result.err().and_then(|e| e.raw_os_error())))
    });
    for (what, error) in refused {
        assert_eq!(error, Some(EROFS), "{what}");
    }
    assert_eq!(read(fixture.public.join("docs/kept.txt")).unwrap(), "two");
    let mut content = tree(&fixture.content);
    content.sort();
    let docs = fixture.content.join("docs");
    assert_eq!(content, [docs.clone(), docs.join("kept.txt")]);
    assert_eq!(fixture.remote.paths(), ["docs/kept.txt", "online.txt"]);
    assert_eq!(fixture.remote.fetches(), 1);
}

#[test]
fn mount_leaves_web_only_items_out() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("page", "")]);
    remote.set_web_only("page");
    remote.list_raw_name("..");
    remote.list_raw_name("x/y");
    let fixture = fixture(remote);
    assert_eq!(
        names(fixture.public.clone()),
        [".nomedia", "a.txt", "page.tuna-web"]
    );
    let missing = stat(fixture.public.join("page")).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    assert!(read(fixture.public.join("page.tuna-web"))
        .unwrap()
        .contains("web browser"));
    assert_eq!(fixture.remote.fetches(), 0);
}

#[test]
fn mount_stat_of_an_unknown_size_fails() {
    let remote = MockRemote::with(&[("a.txt", "one")]);
    remote.omit_metadata("a.txt");
    let fixture = fixture(remote);
    assert_eq!(names(fixture.public.clone()), [".nomedia", "a.txt"]);
    let error = stat(fixture.public.join("a.txt")).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(EIO), "{error}");
    assert_eq!(fixture.remote.fetches(), 0);
}

#[test]
fn mount_of_a_new_account_folder_survives_a_restart() {
    let bus = Bus::start();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (home, state, data) = (base.join("home"), base.join("state"), base.join("data"));
    fs::create_dir(&home).unwrap();
    fs::create_dir(&state).unwrap();
    let server = DavServer::with(&[("a.txt", "one")]);
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let _goa = Goa::start(&bus.address, &[Account::nextcloud("a", &server)]);
    let (root, content) = (home.join("Nextcloud"), data.join("a/files"));
    let mode = |path: &Path| fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777;

    // The first start makes the folder, the second finds it recorded.
    for start in ["first", "second"] {
        let opened = accounts::open_with_placeholders(&client, &home, &state, &data);
        let opened = zbus::block_on(opened).unwrap();
        assert!(opened.skipped.is_empty(), "{start}: {:?}", opened.skipped);
        let drive = opened.folders[0].drive();
        assert_eq!(drive.root(), root, "{start}");
        assert_eq!(drive.content_folder(), content, "{start}");
        assert_eq!(mode(&content), 0o700, "{start}");
        let names = fs::read_to_string(state.join("folders.json")).unwrap();
        assert!(names.contains(r#""layout":"mounted""#), "{names}");
        drive.refresh(&|_| {}).unwrap();
        assert_eq!(read(root.join("a.txt")).unwrap(), "one", "{start}");

        // Dropping the folders unmounts.
        drop(opened);
        assert!(tree(&root).is_empty(), "{start}");
        assert_eq!(mode(&root), 0o500, "{start}");
    }
}

#[test]
fn mount_goes_and_comes_with_the_account() {
    let bus = Bus::start();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (home, state, data) = (base.join("home"), base.join("state"), base.join("data"));
    fs::create_dir(&home).unwrap();
    fs::create_dir(&state).unwrap();
    let server = DavServer::with(&[("a.txt", "one"), ("b.txt", "two")]);
    let client = zbus::block_on(connect(&bus.address).build()).unwrap();
    let goa = Goa::start(&bus.address, &[Account::nextcloud("a", &server)]);
    let builder = service::serve(connect(&bus.address), Vec::new());
    let connection = zbus::block_on(builder.build()).unwrap();
    let _syncing = zbus::block_on(service::start_syncing(&connection, FAST)).unwrap();
    let settle = Duration::from_millis(20);
    let following = accounts::follow_with_placeholders(&connection, &home, &state, settle, &data);
    let _following = zbus::block_on(following).unwrap();

    let root = home.join("Nextcloud");
    let folders = || {
        let folders: Vec<(String, String)> = call(&client, "ListFolders", &()).unwrap();
        folders.len()
    };
    let readable = |name: &str, content: &str| {
        let path = root.join(name);
        bounded(move || fs::read_to_string(path).ok()).as_deref() == Some(content)
    };
    // While mounted, the root has the mode of the content folder, 0700.
    let closed = || {
        let mode = fs::symlink_metadata(&root).unwrap().permissions().mode();
        folders() == 0 && mode & 0o7777 == 0o500
    };
    wait_until("mounted", || readable("a.txt", "one"));

    goa.switch_files("a", false);
    wait_until("unmounted", closed);
    assert!(tree(&root).is_empty());

    goa.switch_files("a", true);
    wait_until("mounted again", || readable("b.txt", "two"));
    assert!(readable("a.txt", "one"));
    assert_eq!(folders(), 1);

    // A file held open keeps the old drive, so the next one waits for it.
    let path = root.join("a.txt");
    let file = bounded(move || fs::File::open(path)).unwrap();
    goa.switch_files("a", false);
    wait_until("unmounted with a file open", closed);
    goa.switch_files("a", true);
    give_it_time();
    assert!(closed(), "reopened while a file was open");
    drop(file);
    wait_until("mounted after the close", || readable("a.txt", "one"));
    wait_until("listed after the close", || folders() == 1);

    goa.switch_files("a", false);
    wait_until("unmounted at the end", closed);
}

#[test]
fn catalogue_lists_offline_after_a_restart() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("docs/b.txt", "three")]);
    let fixture = fixture(remote);
    fixture.remote.set_offline(true);
    let fixture = fixture.restart(|base| {
        let file = base.join("store.json.catalogue");
        let mode = fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    });
    let public = fixture.public.clone();
    assert_eq!(names(public.clone()), [".nomedia", "a.txt", "docs"]);
    assert_eq!(names(public.join("docs")), ["b.txt"]);
    let file = stat(public.join("docs/b.txt")).unwrap();
    assert_eq!(file.len(), 5);
    let since = file.modified().unwrap();
    let since = since.duration_since(std::time::UNIX_EPOCH).unwrap();
    assert_eq!(since.as_secs(), 1_700_000_002);
    let error = read(public.join("docs/b.txt")).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(ENETUNREACH), "{error}");
    assert!(tree(&fixture.content).is_empty());
}

#[test]
fn inode_numbers_survive_a_restart_and_a_download() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("docs/b.txt", "two"), ("gone", "x")]);
    let fixture = fixture(remote);
    // Local ones, which no listing has.
    fs::create_dir(fixture.content.join("mine")).unwrap();
    fs::write(fixture.content.join("mine/new"), "local").unwrap();
    std::os::unix::fs::symlink("a.txt", fixture.content.join("link")).unwrap();
    let paths = ["a.txt", "docs", "docs/b.txt", "gone", "mine", "mine/new"];
    let numbers = |public: &Path| {
        let mut numbers: Vec<_> = paths.map(|path| inode(public.join(path))).into();
        let link = public.join("link");
        let link = bounded(move || fs::symlink_metadata(link).unwrap());
        numbers.push(std::os::unix::fs::MetadataExt::ino(&link));
        numbers
    };
    assert_eq!(read(fixture.public.join("gone")).unwrap(), "x");
    let before = numbers(&fixture.public);
    // Downloaded, then no longer listed: it keeps its number.
    fixture.remote.remove("gone");
    fixture.drive.refresh(&|_| {}).unwrap();

    let fixture = fixture.restart(|_| {});
    assert_eq!(numbers(&fixture.public), before);
    assert_eq!(read(fixture.public.join("a.txt")).unwrap(), "one");
    assert_eq!(numbers(&fixture.public), before);

    let fixture = fixture.restart(|_| {});
    fixture.drive.refresh(&|_| {}).unwrap();
    assert_eq!(numbers(&fixture.public), before);
    fixture.remote.write("later", "new");
    fixture.drive.refresh(&|_| {}).unwrap();
    assert!(!before.contains(&inode(fixture.public.join("later"))));
}

#[test]
fn lost_catalogue_keeps_local_files() {
    let remote = MockRemote::with(&[("kept.txt", "one"), ("online.txt", "two")]);
    let mut fixture = fixture(remote);
    fixture.drive.pin("kept.txt", &|_| {}).unwrap();
    let kept = inode(fixture.public.join("kept.txt"));
    let online = inode(fixture.public.join("online.txt"));
    let unknown = r#"{"version":99}"#;
    for damage in [None, Some("{"), Some(unknown)] {
        fixture = fixture.restart(|base| {
            let file = base.join("store.json.catalogue");
            match damage {
                Some(damage) => fs::write(file, damage).unwrap(),
                None => fs::remove_file(file).unwrap(),
            }
        });
        assert_eq!(names(fixture.public.clone()), [".nomedia", "kept.txt"]);
        assert_eq!(read(fixture.public.join("kept.txt")).unwrap(), "one");
        let number = inode(fixture.public.join("kept.txt"));
        assert!(number > kept && number > online);
        fixture.drive.refresh(&|_| {}).unwrap();
        assert_eq!(
            names(fixture.public.clone()),
            [".nomedia", "kept.txt", "online.txt"]
        );
        assert!(inode(fixture.public.join("online.txt")) > online);
        let content = tree(&fixture.content);
        assert_eq!(content, [fixture.content.join("kept.txt")]);
    }
}

#[test]
fn mount_open_file_is_left_alone_until_closed() {
    let remote = MockRemote::with(&[("a.txt", "one")]);
    let fixture = fixture(remote);
    let path = fixture.public.join("a.txt");
    let open = || {
        let path = path.clone();
        bounded(move || fs::File::open(path).unwrap())
    };
    // The first open downloads, the second finds the file local.
    let (first, second) = (open(), open());
    fixture.remote.write("a.txt", "new");
    for file in [first, second] {
        fixture.drive.sync(&|_| {}).unwrap();
        assert!(fixture.drive.free_up_space("a.txt", &|_| {}).is_err());
        assert_eq!(
            fs::read_to_string(fixture.content.join("a.txt")).unwrap(),
            "one"
        );
        drop(file);
    }
    // The kernel releases a file a moment after it is closed.
    wait_until("the update", || {
        fixture.drive.sync(&|_| {}).unwrap();
        fs::read_to_string(fixture.content.join("a.txt")).unwrap() == "new"
    });
    assert_eq!(read(path.clone()).unwrap(), "new");
}

/// One download in an hour: no test waits for the next one.
fn one_download() -> Limit {
    Limit {
        downloads: 1,
        window: Duration::from_secs(3600),
        ..Limit::default()
    }
}

#[test]
fn opens_beyond_the_download_limit_fail() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("b.txt", "two"), ("c.txt", "three")]);
    let told = Arc::default();
    let fixture = guarded(remote, one_download(), Readers::default(), &told);
    let public = fixture.public.clone();
    assert_eq!(read(public.join("a.txt")).unwrap(), "one");
    for name in ["b.txt", "c.txt"] {
        let error = read(public.join(name)).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(EAGAIN), "{error}");
    }
    assert_eq!(fixture.remote.fetches(), 1);
    assert_eq!(told.load(Ordering::Relaxed), 1);
    // Local files are not limited.
    assert_eq!(read(public.join("a.txt")).unwrap(), "one");
    assert!(!fixture.content.join("b.txt").exists());
}

#[test]
fn pin_is_not_limited() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("b.txt", "two"), ("c.txt", "three")]);
    let told = Arc::default();
    let fixture = guarded(remote, one_download(), Readers::default(), &told);
    let public = fixture.public.clone();
    assert_eq!(read(public.join("a.txt")).unwrap(), "one");
    fixture.drive.pin("b.txt", &|_| {}).unwrap();
    fixture.drive.open("c.txt", &|_| {}).unwrap();
    assert_eq!(read(public.join("b.txt")).unwrap(), "two");
    assert_eq!(fixture.remote.fetches(), 3);
    assert_eq!(told.load(Ordering::Relaxed), 0);
}

#[test]
fn a_thumbnailer_open_downloads_nothing() {
    let data = tempfile::tempdir().unwrap();
    let thumbnailers = data.path().join("thumbnailers");
    fs::create_dir(&thumbnailers).unwrap();
    // `cat` stands for the thumbnailer.
    let entry = "[Thumbnailer Entry]\nExec=cat %i\n";
    fs::write(thumbnailers.join("cat.thumbnailer"), entry).unwrap();
    let search = std::env::var_os("PATH").unwrap();
    let readers = Readers::from_data_folders(&[data.path().to_owned()], &search);
    let remote = MockRemote::with(&[("a.txt", "one")]);
    let told = Arc::default();
    let fixture = guarded(remote, one_download(), readers, &told);
    let path = fixture.public.join("a.txt");
    let cat = |path: PathBuf| {
        bounded(move || {
            let mut cat = std::process::Command::new("cat");
            cat.arg(path).env("LC_ALL", "C").output().unwrap()
        })
    };

    let refused = cat(path.clone());
    assert!(!refused.status.success());
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(message.contains("Operation not permitted"), "{message}");
    assert_eq!(fixture.remote.fetches(), 0);
    assert!(tree(&fixture.content).is_empty());

    // Another program downloads it, within a limit that the refusal left
    // whole, and then the thumbnailer reads it too.
    assert_eq!(read(path.clone()).unwrap(), "one");
    assert_eq!(cat(path).stdout, b"one");
    assert_eq!(told.load(Ordering::Relaxed), 0);
}
