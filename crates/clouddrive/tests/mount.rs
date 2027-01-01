//! The mount of a drive (G-CLOUDDRIVE-MOUNT), over the mock remote.
//! These tests make real FUSE mounts, which need /dev/fuse and fusermount3, so
//! a plain `cargo test` leaves them out. Run them with
//! `cargo test -p tuna-clouddrive --features mount-tests --test mount`.
//! Dropping the [`Mounted`] unmounts, also when a test fails, and every access
//! through the mount has a time limit.

mod support;

use std::fs;
use std::io::{self, Seek, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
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
const EPERM: i32 = 1;
const EIO: i32 = 5;
const EINVAL: i32 = 22;
const EEXIST: i32 = 17;
const ENOTEMPTY: i32 = 39;
const EAGAIN: i32 = 11;
const NOATIME: i32 = rustix::fs::OFlags::NOATIME.bits() as i32;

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
    stat(path).unwrap().ino()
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

/// `truncate(2)`, which takes a path and opens nothing.
fn truncate(path: &Path, size: u64) -> io::Result<()> {
    let script = "import os, sys\ntry: os.truncate(sys.argv[1], int(sys.argv[2]))\n\
        except OSError as error: sys.exit(error.errno)";
    let status = std::process::Command::new("python3")
        .args(["-I", "-c", script])
        .arg(path)
        .arg(size.to_string())
        .status()?;
    match status.code() {
        Some(0) => Ok(()),
        Some(error) => Err(io::Error::from_raw_os_error(error)),
        None => Err(io::Error::other("python3 was killed")),
    }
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
fn mount_write_uploads() {
    let remote = MockRemote::with(&[
        ("local.txt", "a long first version"),
        ("online.txt", "online"),
        ("cut.txt", "to be cut"),
        ("docs/kept.txt", "two"),
    ]);
    let fixture = fixture(remote);
    fixture.drive.pin("local.txt", &|_| {}).unwrap();
    let public = fixture.public.clone();
    bounded(move || {
        // Truncated on open.
        fs::write(public.join("local.txt"), "new").unwrap();
        // Downloaded first, so that the rest of it stays.
        let mut online = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(public.join("online.txt"))
            .unwrap();
        online.write_all_at(b"ON", 0).unwrap();
        online.seek(io::SeekFrom::End(0)).unwrap();
        online.write_all(b"!").unwrap();
        online.sync_all().unwrap();
        // By its path, with no open.
        truncate(&public.join("cut.txt"), 5).unwrap();
        fs::write(public.join("new.txt"), "made here").unwrap();
        let mut appended = fs::OpenOptions::new()
            .append(true)
            .open(public.join("new.txt"))
            .unwrap();
        appended.write_all(b" and more").unwrap();
        // Only the server has `docs`.
        fs::write(public.join("docs/new.txt"), "in a server folder").unwrap();
        fs::create_dir(public.join("folder")).unwrap();
        fs::write(public.join("folder/inner.txt"), "inner").unwrap();

        let path = public.join("new.txt");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400)).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o400);
        let at = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let file = fs::File::open(&path).unwrap();
        file.set_modified(at).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), at);
    });
    // The two that were only online.
    assert_eq!(fixture.remote.fetches(), 3);
    let report = fixture.drive.sync(&|_| {}).unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    for (path, content) in [
        ("local.txt", "new"),
        ("online.txt", "ONline!"),
        ("cut.txt", "to be"),
        ("new.txt", "made here and more"),
        ("docs/new.txt", "in a server folder"),
        ("docs/kept.txt", "two"),
        ("folder/inner.txt", "inner"),
    ] {
        assert_eq!(
            fixture.remote.read(path).as_deref(),
            Some(content),
            "{path}"
        );
    }
    assert_eq!(fixture.remote.paths().len(), 7);
}

#[test]
fn mount_write_of_an_online_only_file_offline_changes_nothing() {
    let remote = MockRemote::with(&[("a.txt", "one")]);
    let fixture = fixture(remote);
    fixture.remote.set_offline(true);
    let path = fixture.public.join("a.txt");
    let errors = bounded(move || {
        let open = |options: &mut fs::OpenOptions| options.open(&path).map(drop);
        [
            open(fs::OpenOptions::new().write(true)),
            open(fs::OpenOptions::new().append(true)),
            open(fs::OpenOptions::new().write(true).truncate(true)),
            truncate(&path, 0),
        ]
        .map(|result| result.err().and_then(|error| error.raw_os_error()))
    });
    assert_eq!(errors, [Some(ENETUNREACH); 4]);
    let path = fixture.public.join("a.txt");
    let refused = bounded(move || fs::set_permissions(path, fs::Permissions::from_mode(0o700)));
    assert_eq!(refused.unwrap_err().raw_os_error(), Some(EPERM));
    assert!(tree(&fixture.content).is_empty());
    assert_eq!(stat(fixture.public.join("a.txt")).unwrap().len(), 3);
    assert_eq!(fixture.remote.fetches(), 0);
}

#[test]
fn mount_write_conflict_keeps_both() {
    let remote = MockRemote::with(&[("a.txt", "one")]);
    let fixture = fixture(remote);
    fixture.drive.pin("a.txt", &|_| {}).unwrap();
    let path = fixture.public.join("a.txt");
    let writing = path.clone();
    let mut file = bounded(move || {
        let mut file = fs::File::create(writing).unwrap();
        file.write_all(b"mine").unwrap();
        file
    });
    fixture.remote.write("a.txt", "theirs");
    // Open, so neither side is replaced.
    fixture.drive.sync(&|_| {}).unwrap();
    assert_eq!(fixture.remote.read("a.txt").as_deref(), Some("theirs"));
    bounded(move || {
        file.write_all(b" still").unwrap();
    });
    let copy = "a (conflicted copy).txt";
    // The kernel releases a file a moment after it is closed.
    wait_until("both versions", || {
        fixture.drive.sync(&|_| {}).unwrap();
        fixture.remote.read(copy).is_some()
    });
    assert_eq!(fixture.remote.read(copy).as_deref(), Some("mine still"));
    assert_eq!(fixture.remote.read("a.txt").as_deref(), Some("theirs"));
    assert_eq!(read(path).unwrap(), "theirs");
    assert_eq!(read(fixture.public.join(copy)).unwrap(), "mine still");
}

#[test]
fn mount_refuses_special_files_and_online_only_changes() {
    let remote = MockRemote::with(&[
        ("online.txt", "one"),
        ("docs/kept.txt", "two"),
        ("gone.txt", "three"),
    ]);
    let fixture = fixture(remote);
    fixture.drive.pin("docs/kept.txt", &|_| {}).unwrap();
    fixture.drive.open("gone.txt", &|_| {}).unwrap();
    let public = fixture.public.clone();
    let (refused, exchange) = bounded(move || {
        // The server keeps it, so no folder may take its name.
        fs::remove_file(public.join("gone.txt")).unwrap();
        let kept = public.join("docs/kept.txt");
        let online = public.join("online.txt");
        let rename = |from: &Path, to: &str| fs::rename(from, public.join(to));
        let fifo = rustix::fs::mknodat(
            rustix::fs::CWD,
            public.join("pipe"),
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR,
            0,
        );
        let exchange = rustix::fs::renameat_with(
            rustix::fs::CWD,
            &kept,
            rustix::fs::CWD,
            &online,
            rustix::fs::RenameFlags::EXCHANGE,
        );
        let refused = [
            ("unlink online", fs::remove_file(&online)),
            ("rename online", rename(&online, "moved")),
            ("mknod", fifo.map_err(io::Error::from)),
            ("mkdir hidden", fs::create_dir(public.join("gone.txt"))),
        ]
        .map(|(what, result)| (what, result.err().and_then(|e| e.raw_os_error())));
        (refused, exchange.map_err(|error| error.raw_os_error()))
    });
    for (what, error) in refused {
        assert_eq!(error, Some(EPERM), "{what}");
    }
    assert_eq!(exchange, Err(EINVAL));
    assert_eq!(read(fixture.public.join("docs/kept.txt")).unwrap(), "two");
    let mut content = tree(&fixture.content);
    content.sort();
    let docs = fixture.content.join("docs");
    assert_eq!(content, [docs.clone(), docs.join("kept.txt")]);
    assert_eq!(
        fixture.remote.paths(),
        ["docs/kept.txt", "gone.txt", "online.txt"]
    );
    assert_eq!(fixture.remote.fetches(), 2);
}

#[test]
fn mount_makes_symlinks_that_are_not_synced() {
    let remote = MockRemote::with(&[("docs/a.txt", "one")]);
    let fixture = fixture(remote);
    let public = fixture.public.clone();
    bounded(move || {
        let link = public.join("docs/link");
        std::os::unix::fs::symlink("/no/where", &link).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("/no/where"));
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    });
    fixture.drive.sync(&|_| {}).unwrap();
    assert_eq!(fixture.remote.paths(), ["docs/a.txt"]);
    assert_eq!(fixture.remote.fetches(), 0);
    let link = fs::read_link(fixture.content.join("docs/link"));
    assert_eq!(link.unwrap(), Path::new("/no/where"));
}

#[test]
fn mount_hard_links_local_files() {
    let remote = MockRemote::with(&[]);
    let fixture = fixture(remote);
    let public = fixture.public.clone();
    // As Send to Cloud Drive saves a file.
    bounded(move || {
        let temporary = public.join(".goutputstream-ABC123");
        fs::write(&temporary, "sent").unwrap();
        fs::hard_link(&temporary, public.join("sent")).unwrap();
        assert_eq!(stat(public.join("sent")).unwrap().nlink(), 2);
        fs::remove_file(&temporary).unwrap();
        assert_eq!(stat(public.join("sent")).unwrap().nlink(), 1);
    });
    fixture.drive.sync(&|_| {}).unwrap();
    assert_eq!(fixture.remote.paths(), ["sent"]);
    assert_eq!(fixture.remote.read("sent").as_deref(), Some("sent"));

    // Open by one name, which then goes: a sync leaves the other alone.
    let public = fixture.public.clone();
    let open = bounded(move || {
        let mut options = fs::OpenOptions::new();
        let open = options.write(true).open(public.join("sent")).unwrap();
        fs::hard_link(public.join("sent"), public.join("second")).unwrap();
        open
    });
    fixture.drive.sync(&|_| {}).unwrap();
    let public = fixture.public.clone();
    bounded(move || fs::remove_file(public.join("sent")).unwrap());
    fixture.remote.write("second", "theirs");
    fixture.drive.sync(&|_| {}).unwrap();
    assert!(fixture.drive.free_up_space("second", &|_| {}).is_err());
    let content = fixture.content.join("second");
    assert_eq!(fs::read_to_string(&content).unwrap(), "sent");
    bounded(move || open.write_all_at(b"more", 0).unwrap());
    // The kernel releases a file a moment after it is closed.
    wait_until("the update", || {
        fixture.drive.sync(&|_| {}).unwrap();
        fs::read_to_string(&content).unwrap() == "theirs"
    });
    fixture.drive.sync(&|_| {}).unwrap();
    let copy = fixture.remote.read("second (conflicted copy)");
    assert_eq!(copy.as_deref(), Some("more"));
}

#[test]
fn mount_refuses_links_over_remote_files() {
    let remote = MockRemote::with(&[("online.txt", "one"), ("gone", "two")]);
    let fixture = fixture(remote);
    fixture.drive.open("gone", &|_| {}).unwrap();
    let public = fixture.public.clone();
    let refused = bounded(move || {
        let symlink = |name: &str| std::os::unix::fs::symlink("x", public.join(name));
        let link = |from: &str, to: &str| fs::hard_link(public.join(from), public.join(to));
        fs::remove_file(public.join("gone")).unwrap();
        fs::write(public.join("mine"), "mine").unwrap();
        symlink("link").unwrap();
        [
            ("symlink online", symlink("online.txt"), EEXIST),
            ("symlink hidden", symlink("gone"), EPERM),
            ("link online", link("online.txt", "new"), EPERM),
            ("link over online", link("mine", "online.txt"), EEXIST),
            ("link a symlink over hidden", link("link", "gone"), EPERM),
        ]
        .map(|(what, result, error)| (what, code(result), error))
    });
    for (what, result, error) in refused {
        assert_eq!(result, Some(error), "{what}");
    }
    fixture.drive.sync(&|_| {}).unwrap();
    assert_eq!(fixture.remote.paths(), ["gone", "mine", "online.txt"]);
    assert_eq!(fixture.remote.read("gone").as_deref(), Some("two"));
}

/// The error of an access that is to fail.
fn code(result: io::Result<()>) -> Option<i32> {
    result.err().and_then(|error| error.raw_os_error())
}

#[test]
fn mount_refuses_to_remove_or_rename_a_server_folder() {
    let remote = MockRemote::with(&[("docs/a.txt", "one"), ("gone", "two")]);
    let fixture = fixture(remote);
    fixture.drive.open("docs/a.txt", &|_| {}).unwrap();
    fixture.drive.open("gone", &|_| {}).unwrap();
    let public = fixture.public.clone();
    bounded(move || {
        fs::remove_file(public.join("docs/a.txt")).unwrap();
        fs::remove_file(public.join("gone")).unwrap();
        fs::create_dir(public.join("up")).unwrap();
        fs::write(public.join("up/new"), "new").unwrap();
        fs::create_dir(public.join("mine")).unwrap();
    });
    // Uploaded, and in no listing yet.
    fixture.drive.sync(&|_| {}).unwrap();
    let public = fixture.public.clone();
    let refused = bounded(move || {
        let rename = |from: &str, to: &str| fs::rename(public.join(from), public.join(to));
        [
            // It shows nothing, and the server still has its file.
            ("rmdir", fs::remove_dir(public.join("docs"))),
            ("rename", rename("docs", "moved")),
            ("rename onto", rename("mine", "docs")),
            ("rmdir uploaded", fs::remove_dir(public.join("up"))),
            ("rename uploaded", rename("up", "moved")),
            ("rename onto uploaded", rename("mine", "up")),
            ("rename onto hidden", rename("mine", "gone")),
        ]
        .map(|(what, result)| (what, code(result)))
    });
    for (what, error) in refused {
        assert_eq!(error, Some(EPERM), "{what}");
    }
    assert_eq!(
        names(fixture.public.clone()),
        [".nomedia", "docs", "mine", "up"]
    );
    assert_eq!(fixture.remote.paths(), ["docs/a.txt", "gone", "up/new"]);
}

#[test]
fn mount_removes_and_renames_local_folders() {
    let remote = MockRemote::with(&[]);
    let fixture = fixture(remote);
    let public = fixture.public.clone();
    let mut file = bounded(move || {
        fs::create_dir_all(public.join("mine/sub")).unwrap();
        fs::write(public.join("mine/sub/a"), "one").unwrap();
        fs::create_dir(public.join("empty")).unwrap();
        fs::File::open(public.join("mine/sub/a")).unwrap()
    });
    let public = fixture.public.clone();
    let numbers = ["mine", "mine/sub", "mine/sub/a"].map(|path| inode(public.join(path)));
    bounded(move || {
        let full = fs::remove_dir(public.join("mine"));
        assert_eq!(code(full), Some(ENOTEMPTY));
        let onto = fs::rename(public.join("empty"), public.join("mine"));
        assert_eq!(code(onto), Some(ENOTEMPTY));
        fs::remove_dir(public.join("empty")).unwrap();
        fs::rename(public.join("mine"), public.join("moved")).unwrap();
    });
    let public = fixture.public.clone();
    assert_eq!(names(public.clone()), [".nomedia", "moved"]);
    let moved = ["moved", "moved/sub", "moved/sub/a"].map(|path| inode(public.join(path)));
    assert_eq!(moved, numbers);

    // The open file is protected where it is now.
    fixture.drive.sync(&|_| {}).unwrap();
    fixture.remote.write("moved/sub/a", "theirs");
    fixture.drive.sync(&|_| {}).unwrap();
    let content = fixture.content.join("moved/sub/a");
    assert_eq!(fs::read_to_string(&content).unwrap(), "one");
    assert!(fixture.drive.free_up_space("moved/sub/a", &|_| {}).is_err());
    let mut read = String::new();
    io::Read::read_to_string(&mut file, &mut read).unwrap();
    assert_eq!(read, "one");
    drop(file);
    wait_until("the update", || {
        fixture.drive.sync(&|_| {}).unwrap();
        fs::read_to_string(&content).unwrap() == "theirs"
    });
}

#[test]
fn mount_rename_of_a_folder_during_an_upload_loses_nothing() {
    let remote = MockRemote::with(&[]);
    let fixture = fixture(remote);
    let public = fixture.public.clone();
    bounded(move || {
        fs::create_dir(public.join("mine")).unwrap();
        fs::write(public.join("mine/a"), "content").unwrap();
    });
    let public = fixture.public.clone();
    fixture.remote.during_next_upload(move || {
        bounded(move || fs::rename(public.join("mine"), public.join("moved")).unwrap());
    });
    for _ in 0..2 {
        let report = fixture.drive.sync(&|_| {}).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
    }
    // Nothing is removed or renamed there, and the old name stays hidden.
    assert_eq!(fixture.remote.paths(), ["mine/a", "moved/a"]);
    assert_eq!(read(fixture.public.join("moved/a")).unwrap(), "content");
    assert!(names(fixture.public.join("mine")).is_empty());
}

#[test]
fn stand_ins_act_as_in_a_real_folder() {
    let remote = MockRemote::with(&[("page", "")]);
    remote.set_web_only("page");
    let fixture = fixture(remote);
    fixture.drive.sync(&|_| {}).unwrap();
    let public = fixture.public.clone();
    assert!(read(public.join("page.tuna-web"))
        .unwrap()
        .contains("web browser"));
    bounded(move || {
        let moved = public.join("moved.tuna-web");
        fs::rename(public.join("page.tuna-web"), &moved).unwrap();
        assert!(fs::read_to_string(&moved).unwrap().contains("web browser"));
        fs::remove_file(moved).unwrap();
    });
    assert_eq!(names(fixture.public.clone()), [".nomedia"]);
    fixture.drive.sync(&|_| {}).unwrap();
    assert_eq!(names(fixture.public.clone()), [".nomedia", "page.tuna-web"]);
    assert_eq!(fixture.remote.paths(), ["page"]);
    assert_eq!(fixture.remote.fetches(), 0);
}

/// As GLib saves: a temporary file, renamed over the target.
fn save_by_rename(folder: PathBuf, name: &'static str, content: &'static str) {
    bounded(move || {
        let temporary = folder.join(".goutputstream-ABC123");
        let mut file = fs::File::create_new(&temporary).unwrap();
        file.write_all(content.as_bytes()).unwrap();
        file.sync_all().unwrap();
        fs::rename(temporary, folder.join(name)).unwrap();
    });
}

#[test]
fn mount_replace_of_an_online_only_file_keeps_both() {
    let remote = MockRemote::with(&[("a.txt", "theirs")]);
    let fixture = fixture(remote);
    save_by_rename(fixture.public.clone(), "a.txt", "mine");
    assert_eq!(fixture.remote.fetches(), 0);
    assert_eq!(read(fixture.public.join("a.txt")).unwrap(), "mine");
    assert_eq!(names(fixture.public.clone()), [".nomedia", "a.txt"]);
    // The kernel releases the saved file a moment after it is closed.
    wait_until("both versions", || {
        fixture.drive.sync(&|_| {}).unwrap();
        let copy = fixture.remote.read("a (conflicted copy).txt");
        copy.as_deref() == Some("mine")
    });
    assert_eq!(read(fixture.public.join("a.txt")).unwrap(), "theirs");
}

#[test]
fn mount_delete_and_rename_change_nothing_remote() {
    let remote = MockRemote::with(&[("gone", "one"), ("docs/old", "two"), ("pinned", "three")]);
    let fixture = fixture(remote);
    fixture.drive.open("gone", &|_| {}).unwrap();
    fixture.drive.open("docs/old", &|_| {}).unwrap();
    fixture.drive.pin("pinned", &|_| {}).unwrap();
    let public = fixture.public.clone();
    let number = inode(public.join("docs/old"));
    bounded(move || {
        fs::remove_file(public.join("gone")).unwrap();
        fs::remove_file(public.join("pinned")).unwrap();
        fs::rename(public.join("docs/old"), public.join("new")).unwrap();
    });
    let public = fixture.public.clone();
    assert_eq!(inode(public.join("new")), number);
    assert_eq!(names(public.clone()), [".nomedia", "docs", "new"]);
    assert!(names(public.join("docs")).is_empty());

    fixture.drive.sync(&|_| {}).unwrap();
    assert_eq!(
        fixture.remote.paths(),
        ["docs/old", "gone", "new", "pinned"]
    );
    // The pinned file is downloaded again.
    assert_eq!(names(public.clone()), [".nomedia", "docs", "new", "pinned"]);

    // The mark is kept in the catalogue's file.
    let fixture = fixture.restart(|_| {});
    assert!(names(public.join("docs")).is_empty());
    fixture.remote.write("gone", "changed there");
    fixture.drive.refresh(&|_| {}).unwrap();
    assert_eq!(read(public.join("gone")).unwrap(), "changed there");
}

#[test]
fn a_new_file_at_a_freed_name_takes_its_base() {
    let remote = MockRemote::with(&[("a.txt", "one")]);
    let fixture = fixture(remote);
    fixture.drive.open("a.txt", &|_| {}).unwrap();
    let path = fixture.public.join("a.txt");
    bounded(move || {
        fs::remove_file(&path).unwrap();
        fs::write(&path, "new").unwrap();
    });
    fixture.drive.sync(&|_| {}).unwrap();
    assert_eq!(fixture.remote.paths(), ["a.txt"]);
    assert_eq!(fixture.remote.read("a.txt").as_deref(), Some("new"));
}

#[test]
fn mount_open_file_is_left_alone_after_a_rename() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("b.txt", "replaced")]);
    let fixture = fixture(remote);
    fixture.drive.pin("a.txt", &|_| {}).unwrap();
    fixture.drive.pin("b.txt", &|_| {}).unwrap();
    let public = fixture.public.clone();
    let (moved, replaced) = bounded(move || {
        let moved = fs::File::open(public.join("a.txt")).unwrap();
        let mut options = fs::OpenOptions::new();
        let options = options.read(true).write(true);
        let replaced = options.open(public.join("b.txt")).unwrap();
        fs::rename(public.join("a.txt"), public.join("b.txt")).unwrap();
        (moved, replaced)
    });
    // The replaced file is still there for who has it open.
    let replaced = bounded(move || {
        assert_eq!(replaced.metadata().unwrap().len(), 8);
        replaced.set_len(3).unwrap();
        let mut start = [0; 3];
        replaced.read_exact_at(&mut start, 0).unwrap();
        assert_eq!(&start, b"rep");
        replaced
    });
    drop(replaced);
    fixture.remote.write("b.txt", "theirs");
    fixture.drive.sync(&|_| {}).unwrap();
    let content = fixture.content.join("b.txt");
    assert_eq!(fs::read_to_string(&content).unwrap(), "one");
    assert!(fixture.drive.free_up_space("b.txt", &|_| {}).is_err());
    drop(moved);
    wait_until("the update", || {
        fixture.drive.sync(&|_| {}).unwrap();
        fs::read_to_string(&content).unwrap() == "theirs"
    });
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

/// Whether `path` is a mount, which is on another file system than its parent.
/// A path that is gone is no mount: the folder is removed when its mount is
/// detached, and the tests ask about it after that (the old `unwrap` panicked
/// on the missing path instead of answering).
fn is_mount(path: &Path) -> bool {
    let parent = path.parent().unwrap();
    match (fs::metadata(path), fs::metadata(parent)) {
        (Ok(meta), Ok(parent)) => meta.dev() != parent.dev(),
        _ => false,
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
    let mounted = |name: &str, content: &str| is_mount(&root) && readable(name, content);
    // Switched off, the folder is a real one again, with what was downloaded.
    let closed = || {
        let moved = folders() == 0 && !is_mount(&root);
        moved && fs::read_to_string(root.join("a.txt")).ok().as_deref() == Some("one")
    };
    wait_until("mounted", || mounted("a.txt", "one"));

    goa.switch_files("a", false);
    wait_until("moved back", closed);
    assert_eq!(names(root.clone()), ["a.txt"]);
    assert_eq!(folders(), 0);

    // It is entered again, with the files that it has.
    goa.switch_files("a", true);
    wait_until("mounted again", || mounted("b.txt", "two"));
    assert!(readable("a.txt", "one"));
    assert_eq!(folders(), 1);

    // A file held open keeps the old drive, so the next one waits for it.
    let path = root.join("a.txt");
    let file = bounded(move || fs::File::open(path)).unwrap();
    goa.switch_files("a", false);
    wait_until("moved back with a file open", closed);
    goa.switch_files("a", true);
    give_it_time();
    assert!(closed(), "reopened while a file was open");
    drop(file);
    wait_until("mounted after the close", || mounted("a.txt", "one"));
    wait_until("listed after the close", || folders() == 1);

    goa.switch_files("a", false);
    wait_until("moved back at the end", closed);
}

/// A service that follows account `a` with placeholders, with a Trash of its
/// own, on a bus of its own. Dropping it ends it, and with it the mount.
struct Followed {
    // First, so that it is dropped before the connection and the folders.
    _following: accounts::Following,
    _syncing: service::Syncing,
    _connection: zbus::Connection,
    goa: Goa,
    client: zbus::Connection,
    server: DavServer,
    root: PathBuf,
    trash: PathBuf,
    _bus: Bus,
    _dir: tempfile::TempDir,
}

impl Followed {
    fn new() -> Self {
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
        let syncing = zbus::block_on(service::start_syncing(&connection, FAST)).unwrap();
        let trash = base.join("trash");
        let into = trash.clone();
        let take = move |folder: &Path| {
            fs::create_dir_all(&into)?;
            fs::rename(folder, into.join(folder.file_name().unwrap()))
        };
        let following = accounts::follow_with_placeholders_and_trash(
            &connection,
            &home,
            &state,
            Duration::from_millis(20),
            &data,
            Arc::new(take),
        );
        let following = zbus::block_on(following).unwrap();
        let followed = Self {
            _following: following,
            _syncing: syncing,
            _connection: connection,
            goa,
            client,
            server,
            root: home.join("Nextcloud"),
            trash,
            _bus: bus,
            _dir: dir,
        };
        wait_until("mounted", || followed.mounted("a.txt", "one"));
        followed
    }

    fn mounted(&self, name: &str, content: &str) -> bool {
        let path = self.root.join(name);
        is_mount(&self.root)
            && bounded(move || fs::read_to_string(path).ok()).as_deref() == Some(content)
    }

    fn folders(&self) -> usize {
        let folders: Vec<(String, String)> = call(&self.client, "ListFolders", &()).unwrap();
        folders.len()
    }

    /// Pauses syncing, so that what is written stays unsynced.
    fn pause(&self) {
        call::<_, ()>(&self.client, "SetPaused", &(true,)).unwrap();
    }

    /// The account is switched off: the folder is closed, moved back, and
    /// offered for removal.
    /// The wait is for the folder being back as a real folder and offered for
    /// removal, not merely no longer a mount: between the unmount and the move
    /// back the folder is gone, and a wait that only asks "not a mount" returns
    /// in that gap, before its files are readable again; after the move back,
    /// `Follower::advance_slot` still has to call `offer_removal`, before which
    /// `ListUnsynced` fails with `InvalidPath`.
    fn switch_off(&self) {
        self.goa.switch_files("a", false);
        wait_until("moved back", || {
            self.folders() == 0
                && !is_mount(&self.root)
                && fs::read_to_string(self.root.join("a.txt")).ok().as_deref() == Some("one")
        });
        wait_until("removal offered", || {
            !matches!(
                self.unsynced(),
                Err(ref error) if error.starts_with("org.tuna.CloudDrive.Error.InvalidPath:")
            )
        });
    }

    fn root_text(&self) -> String {
        self.root.to_str().unwrap().to_owned()
    }

    fn unsynced(&self) -> Result<Vec<String>, String> {
        call(&self.client, "ListUnsynced", &(self.root_text(),))
    }

    fn remove(&self, listed: &[String]) -> Result<(), String> {
        call(&self.client, "RemoveFolder", &(self.root_text(), listed))
    }
}

#[test]
fn entering_and_leaving_keep_every_file() {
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
    let names = || fs::read_to_string(state.join("folders.json")).unwrap();

    // A real folder, with files that are not synced and some that never are.
    drop(zbus::block_on(accounts::open(&client, &home, &state)).unwrap());
    let files = [
        ("local.txt", "mine"),
        ("folder/unsynced.txt", "unsynced"),
        (".goutputstream-ABC123", "temporary"),
        (".xdp-local.txt-ABC123", "portal"),
    ];
    fs::create_dir(root.join("folder")).unwrap();
    for (name, text) in files {
        fs::write(root.join(name), text).unwrap();
    }
    let inode = fs::metadata(&root).unwrap().ino();
    let before = server.requests().len();

    // Entering moves the folder itself, and the mount shows its files.
    let opened = accounts::open_with_placeholders(&client, &home, &state, &data);
    let opened = zbus::block_on(opened).unwrap();
    assert!(opened.skipped.is_empty(), "{:?}", opened.skipped);
    let drive = opened.folders[0].drive();
    assert_eq!(drive.content_folder(), content);
    assert_eq!(fs::metadata(&content).unwrap().ino(), inode, "moved");
    assert!(is_mount(&root));
    assert!(names().contains(r#""layout":"mounted""#), "{}", names());
    for (name, text) in files {
        assert_eq!(fs::read_to_string(content.join(name)).unwrap(), text);
    }
    assert_eq!(read(root.join("local.txt")).unwrap(), "mine");
    assert_eq!(read(root.join("folder/unsynced.txt")).unwrap(), "unsynced");

    // The mount ends with the drive. A start without the option moves the
    // folder back by one rename.
    drop(opened);
    assert!(tree(&root).is_empty());
    accounts::leave_placeholders(&home, &state, &data);
    assert_eq!(fs::metadata(&root).unwrap().ino(), inode, "moved back");
    assert!(!is_mount(&root) && !content.exists());
    for (name, text) in files {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), text);
    }
    assert_eq!(names(), r#"{"version":1,"folders":{"a":"Nextcloud"}}"#);
    // Nothing was sent: not an upload, not a delete.
    assert_eq!(server.requests().len(), before);
    assert_eq!(server.paths(), ["a.txt"]);
}

#[test]
fn removal_of_a_mounted_folder_lists_unsynced_files() {
    let followed = Followed::new();
    followed.pause();
    let local = followed.root.join("mine.txt");
    bounded(move || fs::write(local, "mine")).unwrap();

    followed.switch_off();
    let listed = followed.unsynced().unwrap();
    let mine = followed.root.join("mine.txt");
    assert_eq!(listed, [mine.to_str().unwrap()]);
    // Nothing holds the old mount, which has ended or ends at once.
    wait_until("removed", || followed.remove(&listed).is_ok());
    assert!(!followed.root.exists());
    let trashed = followed.trash.join("Nextcloud/mine.txt");
    assert_eq!(fs::read_to_string(trashed).unwrap(), "mine");
    assert_eq!(followed.server.read("mine.txt"), None);
}

#[test]
fn a_busy_mount_is_detached_and_loses_nothing() {
    let followed = Followed::new();
    followed.pause();
    // Held open for writing, so the mount is busy when it is unmounted.
    let path = followed.root.join("local.txt");
    let mut held = bounded(move || {
        let mut file = fs::File::create(path).unwrap();
        file.write_all(b"first").unwrap();
        file
    });
    followed.switch_off();
    let (root, content) = (followed.root.clone(), "local.txt");
    assert_eq!(fs::read_to_string(root.join(content)).unwrap(), "first");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "one");

    // What the open file writes lands in the moved folder.
    held = bounded(move || {
        held.write_all(b"+second").unwrap();
        held
    });
    assert_eq!(
        fs::read_to_string(root.join(content)).unwrap(),
        "first+second"
    );
    drop(held);
    assert_eq!(followed.server.read("local.txt"), None);
    assert_eq!(
        fs::read_to_string(root.join(content)).unwrap(),
        "first+second"
    );
}

#[test]
fn removal_waits_for_the_old_mount() {
    let followed = Followed::new();
    followed.pause();
    let path = followed.root.join("a.txt");
    let held = bounded(move || fs::File::open(path)).unwrap();
    followed.switch_off();

    // The files are listed, but not moved while a program has the mount open:
    // it could go on writing into the Trash.
    let listed = followed.unsynced().unwrap();
    let refused = followed.remove(&listed).unwrap_err();
    assert!(
        refused.starts_with("org.tuna.CloudDrive.Error.Failed:"),
        "{refused}"
    );
    give_it_time();
    let refused = followed.remove(&listed).unwrap_err();
    assert!(
        refused.starts_with("org.tuna.CloudDrive.Error.Failed:"),
        "{refused}"
    );
    assert!(followed.root.join("a.txt").exists());
    assert!(!followed.trash.exists());

    drop(held);
    wait_until("removed", || followed.remove(&listed).is_ok());
    assert!(!followed.root.exists());
    let trashed = followed.trash.join("Nextcloud/a.txt");
    assert_eq!(fs::read_to_string(trashed).unwrap(), "one");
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

#[test]
fn an_open_through_the_mount_is_recorded_with_who_asked() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let kept = lines.clone();
    let guard = Guard::new(one_download(), Readers::default(), || {})
        .recording(move |line| kept.lock().unwrap().push(line.to_owned()));
    let remote = MockRemote::with(&[("a.txt", "one"), ("b.txt", "two")]);
    let fixture = fixture_with(remote, |drive| mount_guarded(drive, Arc::new(guard)));
    let public = fixture.public.clone();
    assert_eq!(read(public.join("a.txt")).unwrap(), "one");
    assert!(read(public.join("b.txt")).is_err());
    let lines = lines.lock().unwrap();
    let decisions = ["download started: ", "download refused-limit: "];
    assert_eq!(lines.len(), decisions.len(), "{lines:?}");
    let process = format!("of process {} ", std::process::id());
    for (line, decision) in lines.iter().zip(decisions) {
        assert!(line.starts_with(decision), "{line}");
        assert!(line.contains(&process), "{line}");
        assert!(line.contains("open flags 0o"), "{line}");
        assert!(!line.contains(".txt"), "{line}");
    }
}

/// GLib opens a file so to tell its type by its content, for a listing.
#[test]
fn an_open_that_keeps_the_access_time_downloads_nothing() {
    let remote = MockRemote::with(&[("a.png", "one")]);
    let told = Arc::default();
    let fixture = guarded(remote, one_download(), Readers::default(), &told);
    let path = fixture.public.join("a.png");
    let look = |path: PathBuf| {
        bounded(move || {
            let mut options = fs::OpenOptions::new();
            let file = options.read(true).custom_flags(NOATIME).open(path);
            file.and_then(std::io::read_to_string)
        })
    };
    // Not `EPERM`, after which GLib opens it without the flag.
    let refused = look(path.clone()).unwrap_err();
    assert_eq!(refused.raw_os_error(), Some(EAGAIN), "{refused}");
    assert_eq!(fixture.remote.fetches(), 0);
    assert!(tree(&fixture.content).is_empty());

    // An open to read it downloads it, and then its content can be looked at.
    assert_eq!(read(path.clone()).unwrap(), "one");
    assert_eq!(look(path).unwrap(), "one");
    assert_eq!(told.load(Ordering::Relaxed), 0);
}

/// The home and data of a person, for the built service, with one account.
struct Person {
    bus: Bus,
    server: DavServer,
    _goa: Goa,
    client: zbus::Connection,
    home: PathBuf,
    state: PathBuf,
    data: PathBuf,
    _dir: tempfile::TempDir,
}

impl Person {
    fn new() -> Self {
        let bus = Bus::start();
        let server = DavServer::with(&[("a.txt", "one"), ("b.txt", "two")]);
        let goa = Goa::start(&bus.address, &[Account::nextcloud("a", &server)]);
        let client = zbus::block_on(connect(&bus.address).build()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        fs::create_dir(base.join("home")).unwrap();
        Self {
            bus,
            server,
            _goa: goa,
            client,
            home: base.join("home"),
            state: base.join("state/tuna-clouddrive"),
            data: base.join("data/tuna-clouddrive"),
            _dir: dir,
        }
    }

    fn root(&self) -> PathBuf {
        self.home.join("Nextcloud")
    }

    fn start(&self, arguments: &[&str]) -> Process {
        let child = Command::new(env!("CARGO_BIN_EXE_tuna-clouddrive"))
            .args(arguments)
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", self.state.parent().unwrap())
            .env("XDG_DATA_HOME", self.data.parent().unwrap())
            .env("DBUS_SESSION_BUS_ADDRESS", &self.bus.address)
            .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        Process(child, self.root())
    }

    fn folders(&self) -> usize {
        let folders: Result<Vec<(String, String)>, _> = call(&self.client, "ListFolders", &());
        folders.map_or(0, |folders| folders.len())
    }

    fn readable(&self, name: &str, content: &str) -> bool {
        let path = self.root().join(name);
        bounded(move || fs::read_to_string(path).ok()).as_deref() == Some(content)
    }

    /// Mounts the folder, downloads a file and writes another.
    fn mounted(&self) -> Process {
        let process = self.start(&["--placeholders"]);
        wait_until("mounted", || self.readable("a.txt", "one"));
        let local = self.root().join("local.txt");
        bounded(move || fs::write(local, "mine")).unwrap();
        process
    }

    /// Kills the service, which leaves its mount dead.
    fn killed(&self) -> Process {
        let mut process = self.mounted();
        process.0.kill().unwrap();
        process.0.wait().unwrap();
        wait_until("no service", || self.folders() == 0);
        let root = self.root();
        let error = bounded(move || fs::read_dir(root).map(drop)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotConnected, "{error}");
        process
    }

    /// The content folder has what was read and written through the mount.
    fn content_is_intact(&self, folder: &Path) {
        assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "one");
        assert_eq!(
            fs::read_to_string(folder.join("local.txt")).unwrap(),
            "mine"
        );
    }
}

/// The service as a child process. Its drop kills it and detaches what is
/// mounted at the folder, so that a failed test leaves no mount.
struct Process(Child, PathBuf);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = Command::new("fusermount3")
            .args(["-u", "-z", "--"])
            .arg(&self.1)
            .stderr(Stdio::null())
            .status();
    }
}

#[test]
fn a_dead_mount_is_replaced() {
    // With the option it is mounted again.
    let person = Person::new();
    let _dead = person.killed();
    let _second = person.start(&["--placeholders"]);
    wait_until("mounted again", || person.readable("b.txt", "two"));
    assert!(person.readable("a.txt", "one"));
    assert!(person.readable("local.txt", "mine"));
    person.content_is_intact(&person.data.join("a/files"));

    // Without it, the folder is moved back with every file.
    let person = Person::new();
    let _dead = person.killed();
    let _second = person.start(&[]);
    wait_until("a real folder", || person.folders() == 1);
    person.content_is_intact(&person.root());
    assert!(!person.data.join("a/files").exists());
    let names = fs::read_to_string(person.state.join("folders.json")).unwrap();
    assert!(!names.contains("mounted"), "{names}");
    assert_eq!(person.server.read("a.txt").as_deref(), Some("one"));
}

#[test]
fn a_live_mount_is_not_detached() {
    let person = Person::new();
    let _service = person.mounted();
    accounts::leave_placeholders(&person.home, &person.state, &person.data);
    assert!(person.readable("a.txt", "one"));
    person.content_is_intact(&person.data.join("a/files"));
    let names = fs::read_to_string(person.state.join("folders.json")).unwrap();
    assert!(names.contains(r#""layout":"mounted""#), "{names}");
}

#[test]
fn sigterm_unmounts_the_folder() {
    let person = Person::new();
    let mut service = person.mounted();
    // Held open, so the mount is busy and is detached lazily.
    let path = person.root().join("a.txt");
    let held = bounded(move || fs::File::open(path)).unwrap();
    let child = rustix::process::Pid::from_child(&service.0);
    rustix::process::kill_process(child, rustix::process::Signal::TERM).unwrap();
    let mut status = None;
    wait_until("the end of the process", || {
        status = service.0.try_wait().unwrap();
        status.is_some()
    });
    assert!(status.unwrap().success(), "{status:?}");
    // The empty, closed mount point, not a dead mount.
    let root = person.root();
    assert!(tree(&root).is_empty());
    let mode = fs::symlink_metadata(&root).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o500);
    person.content_is_intact(&person.data.join("a/files"));
    drop(held);
}
