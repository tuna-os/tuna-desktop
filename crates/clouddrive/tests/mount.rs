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
use std::sync::{mpsc, Arc};
use std::time::Duration;

use support::bus::{connect, Bus};
use support::goa::{Account, Goa};
use support::webdav::DavServer;
use support::MockRemote;
use tuna_clouddrive::accounts;
use tuna_clouddrive::drive::Drive;
use tuna_clouddrive::mount::{mount, Mounted};

const ENETUNREACH: i32 = 101;
const EROFS: i32 = 30;
const EIO: i32 = 5;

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
    assert_eq!(names(public.clone()), ["a.txt", "docs"]);
    assert_eq!(names(public.join("docs")), ["b.txt"]);
    let file = stat(public.join("docs/b.txt")).unwrap();
    assert_eq!(file.len(), 5);
    let modified = file.modified().unwrap();
    let since = modified.duration_since(std::time::UNIX_EPOCH).unwrap();
    assert_eq!(since.as_secs(), 1_700_000_002);
    assert!(stat(public.join("docs")).unwrap().is_dir());
    let missing = stat(public.join("no")).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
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
    assert_eq!(names(fixture.public.clone()), ["a.txt", "page.tuna-web"]);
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
    assert_eq!(names(fixture.public.clone()), ["a.txt"]);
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
