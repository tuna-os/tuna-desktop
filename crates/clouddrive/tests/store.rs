//! Records and pins across a restart: the drive is dropped and another is
//! opened over the same root, remote and store.

mod support;

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::Arc;

use support::MockRemote;
use tuna_clouddrive::drive::{Drive, DriveError, Event, ItemState};

const IDENTITY: &str = "mock:alice";
const COPY: &str = "a (conflicted copy).txt";

struct Fixture {
    dir: tempfile::TempDir,
    remote: Arc<MockRemote>,
    /// `None` while the drive is stopped.
    drive: Option<Drive>,
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("root")).unwrap();
        let mut fixture = Self {
            dir,
            remote: MockRemote::with(files),
            drive: None,
        };
        fixture.start();
        fixture.drive().refresh(&|_| {}).unwrap();
        fixture
    }

    /// A drive with `a.txt` pinned at "one".
    fn pinned() -> Self {
        let fixture = Self::new(&[("a.txt", "one")]);
        fixture.pin("a.txt").unwrap();
        fixture
    }

    fn open(&self, identity: &str) -> std::io::Result<Drive> {
        let root = self.dir.path().join("root");
        Drive::with_store(&root, self.remote.clone(), &self.store(), identity)
    }

    fn start(&mut self) {
        self.drive = Some(self.open(IDENTITY).unwrap());
    }

    fn stop(&mut self) {
        self.drive = None;
    }

    fn restart(&mut self) {
        self.stop();
        self.start();
        assert_eq!(self.drive().rejected_store(), None);
    }

    fn drive(&self) -> &Drive {
        self.drive.as_ref().unwrap()
    }

    fn store(&self) -> PathBuf {
        self.dir.path().join("store.json")
    }

    fn stored(&self) -> String {
        fs::read_to_string(self.store()).unwrap()
    }

    fn local(&self, path: &str) -> PathBuf {
        self.dir.path().join("root").join(path)
    }

    fn write(&self, path: &str, content: &str) {
        fs::write(self.local(path), content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.local(path)).unwrap()
    }

    fn state(&self, path: &str) -> ItemState {
        self.drive().state(path).unwrap()
    }

    fn pin(&self, path: &str) -> Result<(), DriveError> {
        self.drive().pin(path, &|_| {})
    }

    fn free(&self, path: &str) -> Result<(), DriveError> {
        self.drive().free_up_space(path, &|_| {})
    }

    fn sync(&self) {
        let report = self.drive().sync(&|_| {}).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
    }

    /// Names in the root.
    fn names(&self) -> Vec<String> {
        names(&self.dir.path().join("root"))
    }

    /// Makes every save fail, also for root: a file cannot be renamed over a
    /// folder.
    fn break_store(&self) {
        let _ = fs::remove_file(self.store());
        fs::create_dir(self.store()).unwrap();
    }

    fn mend_store(&self) {
        fs::remove_dir(self.store()).unwrap();
    }
}

fn names(folder: &std::path::Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_pin_survives_a_restart_and_follows_the_remote() {
    let mut f = Fixture::pinned();
    f.stop();
    f.remote.write("a.txt", "two");
    f.restart();
    f.sync();
    assert_eq!(f.read("a.txt"), "two");
    assert_eq!(f.state("a.txt"), ItemState::Synced);
    assert_eq!(f.names(), ["a.txt"]);

    // Still pinned: a sync brings a lost file back.
    f.stop();
    fs::remove_file(f.local("a.txt")).unwrap();
    f.restart();
    f.sync();
    assert_eq!(f.read("a.txt"), "two");
}

#[test]
fn a_missing_file_with_a_record_never_deletes_the_remote_one() {
    let mut f = Fixture::new(&[("a.txt", "one")]);
    // Downloaded, not pinned.
    f.drive().open("a.txt", &|_| {}).unwrap();
    f.stop();
    fs::remove_file(f.local("a.txt")).unwrap();
    f.restart();
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);
    f.sync();
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);
    assert!(f.names().is_empty());
    assert_eq!(f.remote.read("a.txt").unwrap(), "one");
}

#[test]
fn a_local_edit_made_while_stopped_is_uploaded() {
    let mut f = Fixture::pinned();
    f.stop();
    f.write("a.txt", "mine");
    f.restart();
    f.sync();
    assert_eq!(f.remote.read("a.txt").unwrap(), "mine");
    assert_eq!(f.state("a.txt"), ItemState::Synced);
    assert_eq!(f.names(), ["a.txt"]);
}

#[test]
fn edits_on_both_sides_while_stopped_keep_both_versions() {
    let mut f = Fixture::pinned();
    f.stop();
    f.write("a.txt", "mine");
    f.remote.write("a.txt", "theirs");
    f.restart();
    f.sync();
    assert_eq!(f.read("a.txt"), "theirs");
    assert_eq!(f.read(COPY), "mine");

    // The copy is still to be uploaded, also after another restart.
    f.restart();
    f.sync();
    assert_eq!(f.remote.read(COPY).unwrap(), "mine");
}

#[test]
fn a_freed_file_is_an_unpinned_placeholder_after_a_restart() {
    let mut f = Fixture::pinned();
    f.free("a.txt").unwrap();
    f.restart();
    f.drive().refresh(&|_| {}).unwrap();
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);
    f.sync();
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);
    assert!(f.names().is_empty());
}

#[test]
fn a_remote_deletion_while_stopped_removes_only_an_unchanged_file() {
    let mut f = Fixture::new(&[("clean.txt", "one"), ("edited.txt", "one")]);
    f.pin("clean.txt").unwrap();
    f.pin("edited.txt").unwrap();
    f.stop();
    f.write("edited.txt", "mine");
    f.remote.remove("clean.txt");
    f.remote.remove("edited.txt");
    f.restart();
    f.sync();
    assert_eq!(f.names(), ["edited.txt"]);
    assert_eq!(f.remote.read("edited.txt").unwrap(), "mine");
}

/// Opens the drive over a store it must reject and an empty remote, where a
/// trusted base would delete the local file as remotely deleted.
fn assert_rejected(f: &mut Fixture, identity: &str) {
    f.stop();
    f.remote.remove("a.txt");
    let rejected = fs::read(f.store()).unwrap();
    f.drive = Some(f.open(identity).unwrap());
    let aside = f.drive().rejected_store().expect("rejected").to_owned();
    assert_eq!(fs::read(&aside).unwrap(), rejected);
    assert!(!f.store().exists());
    f.sync();
    assert_eq!(f.read("a.txt"), "one");
    assert_eq!(f.names(), ["a.txt"]);

    // The next store is a good one.
    f.remote.write("a.txt", "one");
    f.pin("a.txt").unwrap();
    f.stop();
    f.drive = Some(f.open(identity).unwrap());
    assert_eq!(f.drive().rejected_store(), None);
    assert_eq!(fs::read(&aside).unwrap(), rejected);
}

#[test]
fn a_store_of_another_account_is_kept_aside_and_loses_no_file() {
    let mut f = Fixture::pinned();
    assert_rejected(&mut f, "mock:bob");
    // An earlier rejected store is not overwritten.
    assert_rejected(&mut f, "mock:carol");
    assert_eq!(names(f.dir.path()).len(), 4);
}

#[test]
fn a_store_of_another_root_is_kept_aside_and_loses_no_file() {
    let mut f = Fixture::pinned();
    f.stop();
    fs::rename(f.local(""), f.dir.path().join("moved")).unwrap();
    fs::create_dir(f.local("")).unwrap();
    f.write("a.txt", "one");
    let root = fs::canonicalize(f.local("")).unwrap();
    let store = f
        .stored()
        .replace(root.to_str().unwrap(), "/somewhere/else");
    fs::write(f.store(), store).unwrap();
    assert_rejected(&mut f, IDENTITY);
}

#[test]
fn a_damaged_store_is_kept_aside_and_loses_no_file() {
    // Each is a change to a good store: (what, by what).
    for (from, to) in [
        ("{", "not json {"),
        ("\"version\":1", "\"version\":2"),
        ("\"a.txt\"", "\"../a.txt\""),
        ("\"a.txt\"", "\"/a.txt\""),
        ("\"digest\":\"", "\"digest\":\"0"),
        ("\"digest\":\"7", "\"digest\":\"+"),
    ] {
        let mut f = Fixture::pinned();
        f.stop();
        let store = f.stored().replacen(from, to, 1);
        assert_ne!(store, f.stored(), "{from}");
        fs::write(f.store(), store).unwrap();
        assert_rejected(&mut f, IDENTITY);
    }
    for damage in [&b""[..], b"\xff\xfe"] {
        let mut f = Fixture::pinned();
        f.stop();
        fs::write(f.store(), damage).unwrap();
        assert_rejected(&mut f, IDENTITY);
    }
}

#[test]
fn one_invalid_path_rejects_every_record() {
    let mut f = Fixture::new(&[("a.txt", "one"), ("b.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.pin("b.txt").unwrap();
    f.stop();
    let store = f.stored().replace("\"b.txt\"", "\"dir/../../b.txt\"");
    fs::write(f.store(), store).unwrap();
    f.remote.remove("b.txt");
    assert_eq!(f.names(), ["a.txt", "b.txt"]);
    fs::remove_file(f.local("b.txt")).unwrap();
    assert_rejected(&mut f, IDENTITY);
}

#[test]
fn a_store_that_cannot_be_read_is_an_error() {
    let mut f = Fixture::pinned();
    f.stop();
    // A link is not followed: it could lead into the drive.
    fs::rename(f.store(), f.dir.path().join("real.json")).unwrap();
    symlink(f.dir.path().join("real.json"), f.store()).unwrap();
    assert!(f.open(IDENTITY).is_err());
    fs::remove_file(f.store()).unwrap();
    fs::create_dir(f.store()).unwrap();
    assert!(f.open(IDENTITY).is_err());
    assert_eq!(f.read("a.txt"), "one");
}

#[test]
fn an_out_of_date_store_loses_no_content() {
    type Step = fn(&Fixture);
    // What the drive does after the store is copied, and the contents that
    // must then exist, here or on the remote.
    let steps: [(Step, &[&str]); 4] = [
        (
            |f| {
                f.remote.write("a.txt", "two");
                f.sync();
            },
            &["two"],
        ),
        (
            |f| {
                f.write("a.txt", "mine");
                f.sync();
            },
            &["mine"],
        ),
        (
            |f| {
                f.write("a.txt", "mine");
                f.remote.write("a.txt", "theirs");
                f.sync();
            },
            &["mine", "theirs"],
        ),
        (|f| f.free("a.txt").unwrap(), &["one"]),
    ];
    for (step, expected) in steps {
        for edited_after in [false, true] {
            let mut f = Fixture::pinned();
            let old = fs::read(f.store()).unwrap();
            step(&f);
            f.stop();
            fs::write(f.store(), old).unwrap();
            let mut expected = expected.to_vec();
            if edited_after {
                f.write("a.txt", "later");
                expected.push("later");
                // Replaced by the later edit, which the remote does not
                // have yet: the old version is on the remote until then.
                expected.retain(|content| *content != "one");
            }
            f.restart();
            f.sync();
            f.sync();
            let local: Vec<_> = f.names().iter().map(|name| f.read(name)).collect();
            for content in expected {
                assert!(local.iter().any(|l| l == content), "{content}: {local:?}");
            }
        }
    }
}

#[test]
fn a_store_inside_the_drive_is_refused() {
    let f = Fixture::new(&[]);
    let root = f.dir.path().join("root");
    fs::create_dir(root.join("sub")).unwrap();
    symlink(root.join("sub"), f.dir.path().join("link")).unwrap();
    for store in [
        root.join("store.json"),
        root.join("sub/store.json"),
        f.dir.path().join("link/store.json"),
        f.dir.path().join("link/../store.json"),
        root.clone(),
    ] {
        let opened = Drive::with_store(&root, f.remote.clone(), &store, IDENTITY);
        let error = opened.err().unwrap_or_else(|| panic!("{store:?}"));
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{store:?}");
    }
    // A sibling whose name only starts like the root's is outside.
    let store = f.dir.path().join("root.json");
    Drive::with_store(&root, f.remote.clone(), &store, IDENTITY).unwrap();
}

#[test]
fn the_store_is_private_and_written_only_when_it_changes() {
    let f = Fixture::new(&[("a.txt", "one"), ("b.txt", "one")]);
    f.sync();
    assert!(!f.store().exists());
    f.pin("a.txt").unwrap();
    let metadata = fs::metadata(f.store()).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o7777, 0o600);
    // Each save makes a new file, so a new inode.
    f.pin("a.txt").unwrap();
    f.drive().open("a.txt", &|_| {}).unwrap();
    f.sync();
    f.free("b.txt").unwrap();
    assert_eq!(fs::metadata(f.store()).unwrap().ino(), metadata.ino());
    assert_eq!(names(f.dir.path()), ["root", "store.json"]);
}

#[test]
fn an_engine_error_text_is_never_stored() {
    let f = Fixture::pinned();
    f.remote.set_failure(Some("access_token=s3cret"));
    assert!(f.pin("a.txt").is_err());
    f.remote.set_failure(None);
    f.write("a.txt", "mine");
    f.sync();
    assert!(!f.stored().contains("s3cret"));
}

#[test]
fn what_did_sync_is_saved_when_another_file_fails() {
    let mut f = Fixture::new(&[("a.txt", "one"), ("b.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.pin("b.txt").unwrap();
    f.remote.write("a.txt", "two");
    fs::remove_file(f.local("b.txt")).unwrap();
    symlink("/nowhere", f.local("b.txt")).unwrap();
    assert_eq!(f.drive().sync(&|_| {}).unwrap().failed.len(), 1);
    f.stop();
    // Clean only if the new base was saved.
    f.remote.remove("a.txt");
    f.restart();
    f.drive().sync(&|_| {}).unwrap();
    assert_eq!(f.names(), ["b.txt"]);
}

#[test]
fn a_failed_save_is_reported_and_leaves_no_pin() {
    let mut f = Fixture::new(&[("a.txt", "one")]);
    f.break_store();
    assert!(matches!(f.pin("a.txt"), Err(DriveError::Local(_))));
    // The content did arrive, and that is what the state says.
    assert_eq!(f.state("a.txt"), ItemState::Synced);
    // Not pinned: a lost file stays a placeholder.
    fs::remove_file(f.local("a.txt")).unwrap();
    assert!(matches!(f.drive().sync(&|_| {}), Err(DriveError::Local(_))));
    assert!(f.names().is_empty());

    assert!(matches!(
        f.drive().open("a.txt", &|_| {}),
        Err(DriveError::Local(_))
    ));
    assert!(matches!(f.free("a.txt"), Err(DriveError::Local(_))));
    assert!(f.names().is_empty());
    assert_eq!(names(f.dir.path()), ["root", "store.json"]);

    // The operation's own error comes first.
    assert!(matches!(f.pin("missing"), Err(DriveError::NotFound)));

    f.mend_store();
    f.pin("a.txt").unwrap();
    f.restart();
    fs::remove_file(f.local("a.txt")).unwrap();
    f.sync();
    assert_eq!(f.read("a.txt"), "one");
}

#[test]
fn a_later_operation_retries_a_failed_save() {
    let mut f = Fixture::pinned();
    f.break_store();
    f.remote.write("a.txt", "two");
    assert!(f.drive().sync(&|_| {}).is_err());
    f.mend_store();
    // Changes nothing itself, and even fails.
    f.remote.set_offline(true);
    assert!(f.drive().sync(&|_| {}).is_err());
    f.remote.set_offline(false);
    f.stop();
    f.remote.write("a.txt", "three");
    f.restart();
    let events = std::cell::RefCell::new(Vec::new());
    f.drive()
        .sync(&|event| events.borrow_mut().push(event))
        .unwrap();
    assert_eq!(f.read("a.txt"), "three");
    assert_eq!(f.names(), ["a.txt"]);
    let conflicts = |event: &Event| matches!(event, Event::Conflict { .. });
    assert!(!events.borrow().iter().any(conflicts));
}

#[test]
fn a_web_only_item_is_not_stored_as_a_file_to_upload() {
    let mut f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.remote.set_web_only("a.gdoc");
    f.sync();
    assert!(f.pin("a.gdoc").is_err());
    assert!(!f.store().exists() || !f.stored().contains("a.gdoc"));

    f.restart();
    assert!(matches!(
        f.drive().state("a.gdoc"),
        Err(DriveError::NotFound)
    ));
    f.sync();
    assert_eq!(f.state("a.gdoc"), ItemState::WebOnly);
    assert!(f.names().is_empty());
}

#[test]
fn a_local_file_in_the_place_of_a_web_only_item_survives_a_restart() {
    for content in ["bytes", "edited"] {
        let mut f = Fixture::new(&[("a.gdoc", "bytes")]);
        f.pin("a.gdoc").unwrap();
        f.write("a.gdoc", content);
        f.remote.set_web_only("a.gdoc");
        for _ in 0..2 {
            let report = f.drive().sync(&|_| {}).unwrap();
            assert!(
                matches!(report.failed.as_slice(), [(_, DriveError::WebOnly)]),
                "{:?}",
                report.failed
            );
            assert_eq!(f.state("a.gdoc"), ItemState::Error);
            assert_eq!(f.names(), ["a.gdoc"]);
            assert_eq!(f.read("a.gdoc"), content);
            assert_eq!(f.remote.read("a.gdoc").unwrap(), "bytes");
            f.restart();
        }
    }
}

/// The listing says web-only, but the item is an ordinary file again when it is
/// pinned, and the download fails: the record is a placeholder, not a new
/// local file.
#[test]
fn a_failed_download_of_a_former_web_only_item_is_not_stored() {
    let f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.remote.set_web_only("a.gdoc");
    f.sync();
    f.remote.write("a.gdoc", "new");
    let remote = f.remote.clone();
    f.remote
        .during_next_fetch(move || remote.set_failure(Some("broken")));
    assert!(f.pin("a.gdoc").is_err());
    assert_eq!(f.state("a.gdoc"), ItemState::Error);
    assert!(!f.store().exists() || !f.stored().contains("a.gdoc"));
}
