//! The sync core against the mock remote, without D-Bus.

mod support;

use std::ffi::OsStr;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use support::MockRemote;
use tuna_clouddrive::drive::{Drive, DriveError, Event, ItemState, Overall, Status};
use tuna_clouddrive::engine::{Access, EngineError, ShareKind};

struct Fixture {
    dir: tempfile::TempDir,
    remote: Arc<MockRemote>,
    drive: Drive,
    events: Mutex<Vec<Event>>,
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("root")).unwrap();
        let remote = MockRemote::with(files);
        let drive = Drive::new(&dir.path().join("root"), remote.clone()).unwrap();
        let fixture = Self {
            dir,
            remote,
            drive,
            events: Mutex::default(),
        };
        fixture.refresh();
        fixture
    }

    fn refresh(&self) -> Vec<String> {
        self.drive.refresh(&|event| self.record(event)).unwrap()
    }

    fn record(&self, event: Event) {
        self.events.lock().unwrap().push(event);
    }

    fn events(&self) -> Vec<Event> {
        std::mem::take(&mut self.events.lock().unwrap())
    }

    fn local(&self, path: &str) -> std::path::PathBuf {
        self.dir.path().join("root").join(path)
    }

    fn write(&self, path: &str, content: &str) {
        fs::write(self.local(path), content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.local(path)).unwrap()
    }

    fn mode(&self, path: &str) -> u32 {
        fs::metadata(self.local(path)).unwrap().permissions().mode() & 0o7777
    }

    fn set_mode(&self, path: &str, mode: u32) {
        fs::set_permissions(self.local(path), fs::Permissions::from_mode(mode)).unwrap();
    }

    fn state(&self, path: &str) -> ItemState {
        self.drive.state(path).unwrap()
    }

    fn status(&self) -> (Overall, usize) {
        let Status { state, files } = self.drive.status();
        (state, files)
    }

    fn pin(&self, path: &str) -> Result<(), DriveError> {
        self.drive.pin(path, &|event| self.record(event))
    }

    fn free(&self, path: &str) -> Result<(), DriveError> {
        self.drive.free_up_space(path, &|event| self.record(event))
    }

    fn sync(&self) {
        let report = self.drive.sync(&|event| self.record(event)).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);
        assert!(report.held.is_empty(), "{:?}", report.held);
    }

    /// Names in the root, so a leftover temporary file fails the test.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.dir.path().join("root"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn changed(path: &str, state: ItemState) -> Event {
    Event::StateChanged {
        path: path.into(),
        state,
    }
}

#[test]
fn a_listed_item_is_an_online_only_placeholder_until_it_is_opened() {
    let f = Fixture::new(&[("docs/a.txt", "one")]);
    assert_eq!(f.state("docs/a.txt"), ItemState::OnlineOnly);
    assert!(f.names().is_empty());
    assert_eq!(f.events(), [changed("docs/a.txt", ItemState::OnlineOnly)]);

    let mut content = String::new();
    f.drive
        .open("docs/a.txt", &|event| f.record(event))
        .unwrap()
        .read_to_string(&mut content)
        .unwrap();
    assert_eq!(content, "one");
    assert_eq!(f.state("docs/a.txt"), ItemState::Synced);
    assert_eq!(
        f.events(),
        [
            changed("docs/a.txt", ItemState::Syncing),
            changed("docs/a.txt", ItemState::Synced)
        ]
    );
}

#[test]
fn a_pinned_item_is_readable_offline_and_follows_the_remote() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.remote.set_offline(true);
    let mut content = String::new();
    f.drive
        .open("a.txt", &|_| {})
        .unwrap()
        .read_to_string(&mut content)
        .unwrap();
    assert_eq!(content, "one");
    f.remote.set_offline(false);

    f.remote.write("a.txt", "two");
    f.refresh();
    assert_eq!(f.state("a.txt"), ItemState::Syncing);
    f.sync();
    assert_eq!(f.read("a.txt"), "two");
    assert_eq!(f.state("a.txt"), ItemState::Synced);

    // Deleted behind the drive's back: the pin brings it back.
    fs::remove_file(f.local("a.txt")).unwrap();
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);
    f.sync();
    assert_eq!(f.read("a.txt"), "two");
    assert_eq!(f.names(), ["a.txt"]);
}

#[test]
fn offline_leaves_a_placeholder_and_a_failure_is_an_error_until_it_works() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.remote.set_offline(true);
    assert!(matches!(
        f.pin("a.txt"),
        Err(DriveError::Engine(EngineError::Offline))
    ));
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);
    f.remote.set_offline(false);

    f.remote.set_failure(Some("quota"));
    assert!(f.pin("a.txt").is_err());
    assert_eq!(f.state("a.txt"), ItemState::Error);
    f.remote.set_failure(None);
    f.pin("a.txt").unwrap();
    assert_eq!(f.state("a.txt"), ItemState::Synced);

    assert!(matches!(f.pin("missing"), Err(DriveError::NotFound)));
    assert!(matches!(
        f.drive.state("missing"),
        Err(DriveError::NotFound)
    ));
}

#[test]
fn a_local_change_is_uploaded() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.write("a.txt", "mine");
    assert_eq!(f.state("a.txt"), ItemState::Syncing);
    f.sync();
    assert_eq!(f.remote.read("a.txt").unwrap(), "mine");
    assert_eq!(f.state("a.txt"), ItemState::Synced);
    assert_eq!(f.names(), ["a.txt"]);
}

#[test]
fn a_sync_of_an_unchanged_tree_asks_for_no_revision_of_any_file() {
    let f = Fixture::new(&[("a.txt", "one"), ("b.txt", "two"), ("sub/c.txt", "three")]);
    for path in ["a.txt", "b.txt", "sub/c.txt"] {
        f.pin(path).unwrap();
    }
    f.sync();
    let before = f.remote.revisions();
    f.sync();
    f.sync();
    assert_eq!(f.remote.revisions(), before, "one request per file");
    for path in ["a.txt", "b.txt", "sub/c.txt"] {
        assert_eq!(f.state(path), ItemState::Synced);
    }
    // Only the file that changed is asked about.
    f.write("b.txt", "mine");
    f.remote.write("sub/c.txt", "theirs");
    f.sync();
    assert_eq!(f.remote.revisions() - before, 2);
    assert_eq!(f.remote.read("b.txt").unwrap(), "mine");
    assert_eq!(f.read("sub/c.txt"), "theirs");
}

/// The default state of a synced file: a placeholder that is not pinned.
#[test]
fn a_sync_of_online_only_files_asks_for_no_revision_of_any_file() {
    let f = Fixture::new(&[("a.txt", "one"), ("b.txt", "two"), ("sub/c.txt", "three")]);
    let paths = ["a.txt", "b.txt", "sub/c.txt"];
    let before = f.remote.revisions();
    for _ in 0..3 {
        f.sync();
    }
    assert_eq!(f.remote.revisions(), before, "one request per file");
    for path in paths {
        assert_eq!(f.state(path), ItemState::OnlineOnly);
    }
    assert!(f.names().is_empty());
    // A change on the remote is still found, and a file that was deleted
    // there, the only one that is asked about.
    f.remote.write("a.txt", "new");
    f.remote.remove("b.txt");
    f.sync();
    assert_eq!(f.remote.revisions() - before, 1);
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);
    assert!(matches!(f.drive.state("b.txt"), Err(DriveError::NotFound)));
    f.pin("a.txt").unwrap();
    assert_eq!(f.read("a.txt"), "new");
    // A file that was uploaded and then deleted locally is a placeholder
    // again, without a request.
    f.write("n.txt", "mine");
    f.sync();
    fs::remove_file(f.local("n.txt")).unwrap();
    let before = f.remote.revisions();
    f.sync();
    assert_eq!(f.remote.revisions(), before);
    assert_eq!(f.state("n.txt"), ItemState::OnlineOnly);
    assert_eq!(f.remote.read("n.txt").unwrap(), "mine");
}

#[test]
fn a_sync_of_web_only_files_asks_for_no_revision_of_any_file() {
    let f = Fixture::new(&[("a.gdoc", "x"), ("b.gdoc", "y")]);
    f.remote.set_web_only("a.gdoc");
    f.remote.set_web_only("b.gdoc");
    f.refresh();
    f.sync();
    let before = f.remote.revisions();
    f.sync();
    f.sync();
    assert_eq!(f.remote.revisions(), before, "one request per file");
    assert_eq!(f.state("a.gdoc"), ItemState::WebOnly);
    assert_eq!(f.state("b.gdoc"), ItemState::WebOnly);
}

#[test]
fn sync_changed_uploads_only_the_files_named_and_lists_nothing() {
    let f = Fixture::new(&[("a.txt", "one"), ("b.txt", "two")]);
    f.pin("a.txt").unwrap();
    f.pin("b.txt").unwrap();
    f.write("a.txt", "mine");
    f.write("b.txt", "also mine");
    f.write("new.txt", "new");
    let listings = f.remote.listings();
    let report = f
        .drive
        .sync_changed(["a.txt", "new.txt", "missing.txt"], &|event| {
            f.record(event)
        })
        .unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(f.remote.listings(), listings);
    assert_eq!(f.remote.read("a.txt").unwrap(), "mine");
    assert_eq!(f.remote.read("new.txt").unwrap(), "new");
    assert_eq!(f.remote.read("b.txt").unwrap(), "two");
    assert_eq!(f.state("a.txt"), ItemState::Synced);
    assert_eq!(f.state("new.txt"), ItemState::Synced);
    assert_eq!(f.state("b.txt"), ItemState::Syncing);
    // The next full sync still finds the one that was not named.
    f.sync();
    assert_eq!(f.remote.read("b.txt").unwrap(), "also mine");
}

#[test]
fn sync_changed_refuses_the_clashes_that_sync_refuses() {
    let f = Fixture::new(&[("file", "remote file"), ("folder/a.txt", "remote")]);
    fs::create_dir_all(f.local("file/sub")).unwrap();
    f.write("file/sub/new.txt", "below a remote file");
    f.write("folder", "a local file");
    f.write("fine.txt", "fine");
    let paths = ["file/sub/new.txt", "folder", "fine.txt"];
    let report = f.drive.sync_changed(paths, &|_| {}).unwrap();
    let failed: Vec<_> = report
        .failed
        .iter()
        .map(|(path, _)| path.as_str())
        .collect();
    assert_eq!(failed, ["file/sub/new.txt", "folder"]);
    let texts: Vec<_> = report.failed.iter().map(|(_, e)| e.to_string()).collect();
    assert!(
        texts[0].contains("file in place of its folder"),
        "{texts:?}"
    );
    assert!(texts[1].contains("folder of this name"), "{texts:?}");
    assert_eq!(f.remote.paths(), ["file", "fine.txt", "folder/a.txt"]);
}

#[test]
fn sync_changed_leaves_held_files_and_says_that_a_sync_must_deal_with_them() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("old.txt"), "another account's").unwrap();
    let remote = MockRemote::with(&[]);
    let drive = Drive::new(dir.path(), remote.clone()).unwrap();
    assert!(drive.holds_changed(["old.txt"]));
    assert_eq!(drive.sync(&|_| {}).unwrap().held, ["old.txt"]);
    assert_eq!(drive.held_files().unwrap(), ["old.txt"]);
    fs::write(dir.path().join("new.txt"), "new").unwrap();
    // Only a sync of the drive finds the new file to be held.
    assert!(drive.holds_changed(["new.txt"]));
    assert!(drive.holds_changed(["gone.txt", "old.txt"]));
    assert!(!drive.holds_changed(["gone.txt"]));
    let report = drive.sync_changed(["new.txt"], &|_| {}).unwrap();
    assert!(report.failed.is_empty());
    assert!(remote.paths().is_empty());
    assert_eq!(drive.held_files().unwrap(), ["old.txt"]);
    assert_eq!(drive.sync(&|_| {}).unwrap().held, ["new.txt", "old.txt"]);
    assert_eq!(drive.held_files().unwrap(), ["new.txt", "old.txt"]);
    // Nothing is held once they are accepted.
    drive.accept_local_files().unwrap();
    assert!(!drive.holds_changed(["new.txt"]));
}

#[test]
fn sync_changed_reports_a_failure_and_does_nothing_while_paused() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.write("a.txt", "mine");
    f.drive.set_paused(true);
    let report = f.drive.sync_changed(["a.txt"], &|_| {}).unwrap();
    assert!(report.paused);
    assert_eq!(f.remote.read("a.txt").unwrap(), "one");
    f.drive.set_paused(false);
    f.remote.set_offline(true);
    let report = f.drive.sync_changed(["a.txt"], &|_| {}).unwrap();
    assert_eq!(report.failed.len(), 1);
    f.remote.set_offline(false);
    let report = f.drive.sync_changed(["a.txt"], &|_| {}).unwrap();
    assert!(report.failed.is_empty());
    assert_eq!(f.remote.read("a.txt").unwrap(), "mine");
}

#[test]
fn free_up_space_drops_only_synced_content() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.free("a.txt").unwrap();
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);
    assert!(f.names().is_empty());
    // No longer pinned, so a sync does not bring it back.
    f.sync();
    assert!(f.names().is_empty());
    assert_eq!(f.remote.read("a.txt").unwrap(), "one");
}

#[test]
fn free_up_space_refuses_unsynced_changes() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.write("a.txt", "mine");
    assert!(matches!(f.free("a.txt"), Err(DriveError::Unsynced)));
    assert_eq!(f.read("a.txt"), "mine");

    // A file the drive has never uploaded is unsynced too.
    f.write("new.txt", "new");
    assert!(f.free("new.txt").is_err());
    assert_eq!(f.read("new.txt"), "new");
}

#[test]
fn free_up_space_refuses_when_the_remote_copy_is_not_confirmed() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.remote.set_offline(true);
    assert!(f.free("a.txt").is_err());
    f.remote.set_offline(false);
    // The local file is now the only copy.
    f.remote.remove("a.txt");
    assert!(matches!(f.free("a.txt"), Err(DriveError::Unsynced)));
    assert_eq!(f.read("a.txt"), "one");
}

#[test]
fn a_two_sided_change_keeps_both_versions() {
    let f = Fixture::new(&[("docs/a.txt", "one")]);
    f.pin("docs/a.txt").unwrap();
    f.write("docs/a.txt", "mine");
    f.remote.write("docs/a.txt", "theirs");
    f.events();
    f.sync();
    let copy = "docs/a (conflicted copy).txt";
    assert_eq!(f.read("docs/a.txt"), "theirs");
    assert_eq!(f.read(copy), "mine");
    assert!(f.events().contains(&Event::Conflict {
        path: "docs/a.txt".into(),
        copy: copy.into()
    }));
    // The copy is a new local file, uploaded by the next sync.
    assert_eq!(f.state(copy), ItemState::Syncing);
    f.sync();
    assert_eq!(f.remote.read(copy).unwrap(), "mine");
    assert_eq!(f.remote.read("docs/a.txt").unwrap(), "theirs");
}

#[test]
fn a_conflict_copy_never_takes_an_existing_name() {
    let f = Fixture::new(&[
        ("a.txt", "one"),
        // Online-only, so nothing on disk shows the name is taken.
        ("a (conflicted copy 2).txt", "remote copy"),
    ]);
    f.pin("a.txt").unwrap();
    f.write("a (conflicted copy).txt", "an older copy");
    f.write("a.txt", "mine");
    f.remote.write("a.txt", "theirs");
    f.pin("a.txt").unwrap();
    assert_eq!(f.read("a.txt"), "theirs");
    assert_eq!(f.read("a (conflicted copy).txt"), "an older copy");
    assert_eq!(f.read("a (conflicted copy 3).txt"), "mine");
    assert_eq!(
        f.remote.read("a (conflicted copy 2).txt").unwrap(),
        "remote copy"
    );
}

#[test]
fn a_conflict_on_the_longest_file_name_keeps_both_versions() {
    let name = format!("{}.txt", "é".repeat(125));
    let f = Fixture::new(&[(&name, "one")]);
    f.pin(&name).unwrap();
    f.write(&name, "mine");
    f.remote.write(&name, "theirs");
    f.pin(&name).unwrap();
    let names = f.names();
    assert_eq!(names.len(), 2, "{names:?}");
    let copy = names.iter().find(|other| **other != name).unwrap();
    assert!(copy.ends_with(" (conflicted copy).txt"), "{copy}");
    assert_eq!(f.read(copy), "mine");
    assert_eq!(f.read(&name), "theirs");
}

#[test]
fn a_save_during_a_download_becomes_a_conflict_copy() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.remote.write("a.txt", "theirs");
    let file = f.local("a.txt");
    f.remote
        .during_next_fetch(move || fs::write(file, "saved meanwhile").unwrap());
    f.sync();
    assert_eq!(f.read("a.txt"), "theirs");
    assert_eq!(f.read("a (conflicted copy).txt"), "saved meanwhile");
}

#[test]
fn a_remote_change_during_an_upload_becomes_a_conflict() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.write("a.txt", "mine");
    let remote = f.remote.clone();
    f.remote
        .before_next_upload(move || remote.write("a.txt", "theirs"));
    f.pin("a.txt").unwrap();
    assert_eq!(f.remote.read("a.txt").unwrap(), "theirs");
    assert_eq!(f.read("a.txt"), "theirs");
    assert_eq!(f.read("a (conflicted copy).txt"), "mine");
}

#[test]
fn a_file_that_grows_during_its_upload_is_sent_as_it_was_and_stays_unsynced() {
    for remote in [&[("a.txt", "one")][..], &[]] {
        let f = Fixture::new(remote);
        if !remote.is_empty() {
            f.pin("a.txt").unwrap();
        }
        f.write("a.txt", "mine");
        let file = f.local("a.txt");
        f.remote.during_next_upload(move || {
            let mut file = fs::File::options().append(true).open(file).unwrap();
            file.write_all(b" and more").unwrap();
        });
        f.sync();
        assert_eq!(f.remote.read("a.txt").unwrap(), "mine");
        assert_eq!(f.read("a.txt"), "mine and more");
        assert_eq!(f.state("a.txt"), ItemState::Syncing);
        assert!(matches!(f.free("a.txt"), Err(DriveError::Unsynced)));

        // What was sent is known as the base: the rest is an ordinary edit.
        f.sync();
        assert_eq!(f.remote.read("a.txt").unwrap(), "mine and more");
        assert_eq!(f.state("a.txt"), ItemState::Synced);
        assert_eq!(f.names(), ["a.txt"]);
    }
}

#[test]
fn a_file_that_shrinks_during_its_upload_fails_and_is_kept() {
    for remote in [&[("a.txt", "one")][..], &[]] {
        let f = Fixture::new(remote);
        if !remote.is_empty() {
            f.pin("a.txt").unwrap();
        }
        f.write("a.txt", "mine and more");
        let file = f.local("a.txt");
        // In place, so the open file is the one that shrinks.
        f.remote
            .during_next_upload(move || fs::write(file, "mine").unwrap());
        let report = f.drive.sync(&|event| f.record(event)).unwrap();
        assert!(
            matches!(
                &report.failed[..],
                [(path, DriveError::Local(error))]
                    if path == "a.txt" && error.kind() == ErrorKind::UnexpectedEof
            ),
            "{:?}",
            report.failed
        );
        let before = remote.first().map(|(_, content)| (*content).to_owned());
        assert_eq!(f.remote.read("a.txt"), before);
        assert_eq!(f.read("a.txt"), "mine");
        assert_eq!(f.state("a.txt"), ItemState::Error);

        // Nothing was recorded, so the next sync sends it without a conflict.
        f.sync();
        assert_eq!(f.remote.read("a.txt").unwrap(), "mine");
        assert_eq!(f.state("a.txt"), ItemState::Synced);
        assert_eq!(f.names(), ["a.txt"]);
    }
}

#[test]
fn a_remote_update_keeps_the_permissions_of_the_local_file() {
    let f = Fixture::new(&[("run.sh", "one"), ("private.txt", "one")]);
    for (path, mode) in [("run.sh", 0o755), ("private.txt", 0o600)] {
        f.pin(path).unwrap();
        f.set_mode(path, mode);
        f.remote.write(path, "two");
        f.sync();
        assert_eq!(f.read(path), "two");
        assert_eq!(f.mode(path), mode, "{path}");
    }

    // In a conflict both versions have the permissions the file had.
    f.write("run.sh", "mine");
    f.remote.write("run.sh", "theirs");
    f.sync();
    assert_eq!(f.read("run.sh"), "theirs");
    assert_eq!(f.mode("run.sh"), 0o755);
    assert_eq!(f.mode("run (conflicted copy).sh"), 0o755);
}

#[test]
fn permissions_changed_during_a_download_are_kept() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.set_mode("a.txt", 0o644);
    f.remote.write("a.txt", "two");
    let file = f.local("a.txt");
    f.remote.during_next_fetch(move || {
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    });
    f.sync();
    assert_eq!(f.read("a.txt"), "two");
    assert_eq!(f.mode("a.txt"), 0o700);
}

#[test]
fn an_update_of_a_private_file_is_private_while_it_downloads() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.set_mode("a.txt", 0o600);
    f.remote.write("a.txt", "two");
    let root = f.local("");
    f.remote.during_next_fetch(move || {
        let modes: Vec<_> = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().permissions().mode() & 0o777)
            .collect();
        assert_eq!(modes, [0o600, 0o600]);
    });
    f.sync();
}

#[test]
fn new_files_and_folders_have_the_usual_permissions() {
    let f = Fixture::new(&[("dir/a.txt", "one")]);
    f.pin("dir/a.txt").unwrap();
    f.write("usual.txt", "");
    fs::create_dir(f.local("usual")).unwrap();
    assert_eq!(f.mode("dir/a.txt"), f.mode("usual.txt"));
    assert_eq!(f.mode("dir"), f.mode("usual"));
}

#[test]
fn an_untracked_local_file_is_never_overwritten() {
    // As after a restart, when the drive has no record of its files.
    let f = Fixture::new(&[("same.txt", "one"), ("other.txt", "theirs")]);
    f.write("same.txt", "one");
    f.write("other.txt", "mine");
    assert_eq!(f.state("same.txt"), ItemState::Syncing);
    f.sync();
    assert_eq!(f.state("same.txt"), ItemState::Synced);
    assert_eq!(f.read("other.txt"), "theirs");
    assert_eq!(f.read("other (conflicted copy).txt"), "mine");
    assert_eq!(f.names().len(), 3);
}

#[test]
fn a_remote_deletion_removes_only_an_unchanged_local_copy() {
    let f = Fixture::new(&[("clean.txt", "one"), ("edited.txt", "one")]);
    f.pin("clean.txt").unwrap();
    f.pin("edited.txt").unwrap();
    f.write("edited.txt", "mine");
    f.remote.remove("clean.txt");
    f.remote.remove("edited.txt");
    f.sync();
    assert_eq!(f.names(), ["edited.txt"]);
    assert_eq!(f.remote.read("edited.txt").unwrap(), "mine");
    assert!(f.drive.state("clean.txt").is_err());
}

#[test]
fn hostile_remote_names_are_rejected() {
    let f = Fixture::new(&[("good.txt", "one")]);
    let hostile = [
        "",
        ".",
        "..",
        "/etc/passwd",
        "../up",
        "a/../../up",
        "a//b",
        "a/b",
        "nul\0",
    ];
    for name in hostile {
        f.remote.list_raw_name(name);
    }
    assert_eq!(f.refresh(), hostile);
    assert_eq!(f.state("good.txt"), ItemState::OnlineOnly);
    for path in [
        "",
        ".",
        "..",
        "/etc/passwd",
        "../up",
        "a/../up",
        "a//b",
        "a/",
        "nul\0",
    ] {
        assert!(
            matches!(f.pin(path), Err(DriveError::InvalidPath)),
            "{path:?}"
        );
        assert!(matches!(f.drive.state(path), Err(DriveError::InvalidPath)));
    }
}

#[test]
fn nothing_is_written_through_a_symlink() {
    let f = Fixture::new(&[("dir/a.txt", "remote"), ("link.txt", "remote")]);
    let outside = f.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("a.txt"), "outside").unwrap();
    let link = |target: &Path, name: &str| {
        std::os::unix::fs::symlink(target, f.local(name)).unwrap();
    };
    link(&outside, "dir");
    link(&outside.join("a.txt"), "link.txt");
    for path in ["dir/a.txt", "link.txt"] {
        assert!(f.pin(path).is_err(), "{path}");
        assert!(f.drive.open(path, &|_| {}).is_err(), "{path}");
        assert!(f.free(path).is_err(), "{path}");
        assert_eq!(f.state(path), ItemState::Error, "{path}");
    }
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    assert_eq!(
        fs::read_to_string(outside.join("a.txt")).unwrap(),
        "outside"
    );
}

#[test]
fn a_new_local_file_is_uploaded_once() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.write("new.txt", "new");
    fs::create_dir_all(f.local("sub/deeper")).unwrap();
    f.write("sub/deeper/b.txt", "below");
    // An ordinary file, though hidden.
    f.write(".hidden", "hidden");
    f.events();
    f.sync();
    for (path, content) in [
        ("new.txt", "new"),
        ("sub/deeper/b.txt", "below"),
        (".hidden", "hidden"),
    ] {
        assert_eq!(f.remote.read(path).as_deref(), Some(content), "{path}");
        assert_eq!(f.state(path), ItemState::Synced, "{path}");
    }
    let events = f.events();
    for state in [ItemState::Syncing, ItemState::Synced] {
        assert!(events.contains(&changed("new.txt", state)), "{events:?}");
    }
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);

    // The hook stays unused: nothing is uploaded again.
    f.remote
        .before_next_upload(|| panic!("a second upload of an unchanged file"));
    f.sync();
    assert!(f.events().is_empty());
}

#[test]
fn a_new_file_made_while_offline_is_uploaded_once_online() {
    let f = Fixture::new(&[]);
    f.remote.set_offline(true);
    f.write("new.txt", "new");
    assert!(matches!(
        f.drive.sync(&|_| {}),
        Err(DriveError::Engine(EngineError::Offline))
    ));
    assert_eq!(f.state("new.txt"), ItemState::Syncing);
    f.remote.set_offline(false);
    // Only a sync looks for new files.
    f.refresh();
    assert_eq!(f.remote.read("new.txt"), None);
    f.sync();
    assert_eq!(f.remote.read("new.txt").unwrap(), "new");
    assert_eq!(f.state("new.txt"), ItemState::Synced);
}

#[test]
fn a_new_file_created_remotely_during_its_upload_keeps_both_versions() {
    let f = Fixture::new(&[]);
    f.write("a.txt", "mine");
    let remote = f.remote.clone();
    f.remote
        .before_next_upload(move || remote.write("a.txt", "theirs"));
    f.sync();
    let copy = "a (conflicted copy).txt";
    assert_eq!(f.read("a.txt"), "theirs");
    assert_eq!(f.read(copy), "mine");
    assert_eq!(f.remote.read("a.txt").unwrap(), "theirs");
    f.sync();
    assert_eq!(f.remote.read(copy).unwrap(), "mine");
}

#[test]
fn links_special_files_and_temporary_files_are_not_uploaded() {
    let f = Fixture::new(&[]);
    let outside = f.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "outside").unwrap();
    symlink(outside.join("secret.txt"), f.local("link.txt")).unwrap();
    symlink(&outside, f.local("folder")).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        f.local("pipe"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();
    f.write(".tuna-clouddrive-1-0.tmp", "a partial download");
    f.write(".goutputstream-ABC123", "a partial save");
    // Not quite our names.
    f.write(".tuna-clouddrive-notes", "a note");
    f.write("goutputstream-x", "another");
    f.sync();
    let uploaded: Vec<_> = f.remote.paths();
    assert_eq!(uploaded, [".tuna-clouddrive-notes", "goutputstream-x"]);
    assert_eq!(f.names().len(), 7);
}

#[test]
fn portal_temporary_files_are_not_uploaded() {
    let fixture = Fixture::new(&[]);
    fs::create_dir(fixture.local("docs")).unwrap();
    let temporary = [".xdp-a.txt-Ab12Cd", "docs/.xdp-b.odt-Ef34Gh"];
    for name in temporary {
        fs::write(fixture.local(name), "half saved").unwrap();
    }
    // Only that prefix: other hidden files are ordinary ones.
    fs::write(fixture.local(".xdpfile"), "mine").unwrap();
    assert!(fixture.drive.sync(&|_| {}).unwrap().failed.is_empty());
    assert_eq!(fixture.remote.paths(), [".xdpfile"]);
    for name in temporary {
        assert_eq!(
            fs::read_to_string(fixture.local(name)).unwrap(),
            "half saved"
        );
    }
}

#[test]
fn a_name_that_is_not_utf8_is_reported_and_other_files_still_sync() {
    let f = Fixture::new(&[]);
    let name = OsStr::from_bytes(b"caf\xe9.txt");
    fs::write(f.dir.path().join("root").join(name), "latin").unwrap();
    f.write("a.txt", "one");
    f.write("z.txt", "two");
    let report = f.drive.sync(&|_| {}).unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let skipped: Vec<_> = report.skipped.iter().map(|(path, _)| path).collect();
    assert_eq!(skipped, [Path::new(name)]);
    assert_eq!(f.remote.paths(), ["a.txt", "z.txt"]);
}

#[test]
fn a_file_and_folder_clash_is_reported_and_changes_nothing() {
    let f = Fixture::new(&[("file", "remote file"), ("folder/a.txt", "remote")]);
    // Each is a file on one side and a folder on the other.
    fs::create_dir_all(f.local("file/sub")).unwrap();
    f.write("file/sub/new.txt", "below a remote file");
    f.write("folder", "a local file");
    f.write("fine.txt", "fine");
    for _ in 0..2 {
        let report = f.drive.sync(&|_| {}).unwrap();
        let failed: Vec<_> = report.failed.iter().map(|(path, _)| path).collect();
        for path in ["file/sub/new.txt", "folder"] {
            assert!(failed.contains(&&path.to_owned()), "{path}: {failed:?}");
        }
    }
    assert_eq!(f.remote.paths(), ["file", "fine.txt", "folder/a.txt"]);
    assert_eq!(f.read("file/sub/new.txt"), "below a remote file");
    assert_eq!(f.read("folder"), "a local file");
}

/// The same for a file the drive already knows: its remote file is deleted
/// and a folder made in its place.
#[test]
fn a_changed_file_is_not_uploaded_over_a_new_remote_folder() {
    let f = Fixture::new(&[("edited", "one"), ("clean", "one")]);
    f.pin("edited").unwrap();
    f.pin("clean").unwrap();
    f.write("edited", "mine");
    for path in ["edited", "clean"] {
        f.remote.remove(path);
        f.remote.write(&format!("{path}/a.txt"), "remote");
    }
    let report = f.drive.sync(&|_| {}).unwrap();
    assert!(report.failed.iter().any(|(path, _)| path == "edited"));
    assert_eq!(f.remote.paths(), ["clean/a.txt", "edited/a.txt"]);
    assert_eq!(f.read("edited"), "mine");
    // Unchanged, so its remote deletion is followed as ever.
    assert_eq!(f.names(), ["edited"]);
}

#[test]
fn a_deleted_or_renamed_local_file_does_not_delete_the_remote_one() {
    let f = Fixture::new(&[]);
    f.write("a.txt", "one");
    f.write("old.txt", "two");
    f.sync();
    fs::remove_file(f.local("a.txt")).unwrap();
    fs::rename(f.local("old.txt"), f.local("new.txt")).unwrap();
    f.sync();
    assert_eq!(f.remote.paths(), ["a.txt", "new.txt", "old.txt"]);
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);
    assert_eq!(f.state("old.txt"), ItemState::OnlineOnly);
    assert_eq!(f.state("new.txt"), ItemState::Synced);
    assert_eq!(f.names(), ["new.txt"]);
}

#[test]
fn a_drive_in_memory_holds_the_files_it_starts_with() {
    let dir = tempfile::tempdir().unwrap();
    let remote = MockRemote::with(&[]);
    assert!(!Drive::new(dir.path(), remote.clone())
        .unwrap()
        .local_files_held());
    fs::write(dir.path().join("a.txt"), "one").unwrap();
    let drive = Drive::new(dir.path(), remote.clone()).unwrap();
    assert!(drive.local_files_held());
    assert_eq!(drive.sync(&|_| {}).unwrap().held, ["a.txt"]);
    assert!(remote.paths().is_empty());
    drive.accept_local_files().unwrap();
    assert!(drive.sync(&|_| {}).unwrap().held.is_empty());
    assert_eq!(remote.paths(), ["a.txt"]);
}

#[test]
fn a_web_address_leaves_a_placeholder_online_only() {
    let f = Fixture::new(&[("docs/a.txt", "one")]);
    let url = "https://drive.example/file/d/1/view?usp=drivesdk";
    f.remote.set_web_url("docs/a.txt", url);
    f.events();
    assert_eq!(f.drive.web_url("docs/a.txt").unwrap(), url);
    assert_eq!(f.state("docs/a.txt"), ItemState::OnlineOnly);
    assert!(f.names().is_empty());
    assert!(f.events().is_empty());
}

#[test]
fn a_file_without_a_web_address_and_a_folder_are_told_apart() {
    let f = Fixture::new(&[("docs/a.txt", "one")]);
    let error = |path| f.drive.web_url(path).unwrap_err();
    assert!(matches!(error("docs/a.txt"), DriveError::NoWebUrl));
    assert!(matches!(error("docs"), DriveError::NotFound));
    assert!(matches!(error("missing"), DriveError::NotFound));
    assert!(matches!(error("../a.txt"), DriveError::InvalidPath));
}

#[test]
fn an_unsafe_web_address_is_refused_and_not_repeated() {
    let f = Fixture::new(&[("a.txt", "one")]);
    for url in [
        "",
        "s3cret",
        "//drive.example/s3cret",
        "http://drive.example/s3cret",
        "javascript:alert('s3cret')",
        "file:///home/s3cret",
        "https://",
        "https:///?s3cret",
        "https://user@drive.example/s3cret",
        "https://user:s3cret@drive.example/",
        "https://:s3cret@drive.example/",
        " https://drive.example/s3cret",
        "https://drive.example/s3cret\n",
        "https://drive.example/a s3cret",
        "https://drive.example/a\ts3cret",
        "https://drive.example/a\0s3cret",
        "https://drive.example/a\u{85}s3cret",
        "https://drive.example/a\u{2003}s3cret",
    ] {
        f.remote.set_web_url("a.txt", url);
        let error = f.drive.web_url("a.txt").expect_err(url);
        assert!(
            matches!(error, DriveError::Engine(EngineError::Other(_))),
            "{url:?}: {error:?}"
        );
        assert!(!format!("{error} {error:?}").contains("s3cret"), "{url:?}");
    }
}

#[test]
fn a_web_address_does_not_wait_for_a_transfer() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.remote.set_web_url("a.txt", "https://drive.example/a");
    let drive = Arc::new(Drive::new(&f.dir.path().join("root"), f.remote.clone()).unwrap());
    let (send, answer) = mpsc::channel();
    let during = drive.clone();
    f.remote.during_next_fetch(move || {
        let (done, wait) = mpsc::channel();
        std::thread::spawn(move || done.send(during.web_url("a.txt").unwrap()));
        send.send(wait.recv_timeout(Duration::from_secs(10)))
            .unwrap();
    });
    drive.pin("a.txt", &|_| {}).unwrap();
    assert_eq!(answer.recv().unwrap().unwrap(), "https://drive.example/a");
}

fn ids(drive: &Drive, path: &str) -> Vec<String> {
    let versions = drive.versions(path).unwrap();
    versions.into_iter().map(|version| version.id).collect()
}

#[test]
fn earlier_versions_are_listed_newest_first() {
    let f = Fixture::new(&[("a.txt", "one")]);
    let (old, tie_b, tie_a, new) = (("old", -5, 1), ("b", 7, 2), ("a", 7, 3), ("new", 9, 4));
    for given in [[old, tie_b, tie_a, new], [tie_a, new, tie_b, old]] {
        f.remote.set_versions("a.txt", &given);
        let versions = f.drive.versions("a.txt").unwrap();
        let listed: Vec<_> = versions
            .iter()
            .map(|version| (version.id.as_str(), version.modified, version.size))
            .collect();
        assert_eq!(listed, [new, tie_a, tie_b, old]);
    }
}

#[test]
fn a_file_without_earlier_versions_is_told_from_one_without_a_history() {
    let f = Fixture::new(&[("a.txt", "one"), ("b.txt", "two")]);
    f.remote.set_versions("a.txt", &[]);
    assert_eq!(f.drive.versions("a.txt").unwrap(), []);
    let error = f.drive.versions("b.txt").unwrap_err();
    assert!(matches!(error, DriveError::NoVersions), "{error:?}");
}

#[test]
fn listing_versions_leaves_a_placeholder_online_only() {
    let f = Fixture::new(&[("docs/a.txt", "one")]);
    f.remote.set_versions("docs/a.txt", &[("v1", 1, 3)]);
    f.events();
    assert_eq!(ids(&f.drive, "docs/a.txt"), ["v1"]);
    assert_eq!(f.state("docs/a.txt"), ItemState::OnlineOnly);
    assert!(f.names().is_empty());
    assert!(f.events().is_empty());
    assert_eq!(f.remote.fetches(), 0);
    assert_eq!(f.remote.read("docs/a.txt").unwrap(), "one");
}

#[test]
fn a_bad_or_duplicate_version_id_is_refused_and_not_repeated() {
    let f = Fixture::new(&[("a.txt", "one")]);
    let longest = "x".repeat(1024);
    f.remote.set_versions("a.txt", &[(&longest, 1, 3)]);
    assert_eq!(ids(&f.drive, "a.txt"), [longest.as_str()]);

    // 1025 bytes, but fewer characters.
    let too_long = format!("s3cret{}x", "é".repeat(509));
    assert_eq!(too_long.len(), 1025);
    for bad in ["", &too_long, "s3cret\n", "s3cret\0", "s3cret\u{85}"] {
        f.remote
            .set_versions("a.txt", &[("good", 2, 3), (bad, 1, 3)]);
        assert_versions_refused(&f, bad);
    }
    // Also when they are not next to each other.
    let duplicate = [("s3cret", 3, 3), ("good", 2, 3), ("s3cret", 1, 3)];
    f.remote.set_versions("a.txt", &duplicate);
    assert_versions_refused(&f, "duplicate");
}

fn assert_versions_refused(f: &Fixture, what: &str) {
    let error = f.drive.versions("a.txt").expect_err(what);
    assert!(
        matches!(error, DriveError::Engine(EngineError::Other(_))),
        "{what:?}: {error:?}"
    );
    assert!(!format!("{error} {error:?}").contains("s3cret"), "{what:?}");
}

#[test]
fn versions_of_what_is_not_a_file_with_bytes_are_refused() {
    let f = Fixture::new(&[("docs/a.txt", "one"), ("a.gdoc", "bytes")]);
    for path in ["docs", "missing", "a.gdoc"] {
        f.remote.set_versions(path, &[("v1", 1, 3)]);
    }
    f.remote.set_web_only("a.gdoc");
    f.refresh();
    let error = |path| f.drive.versions(path).unwrap_err();
    assert!(matches!(error("a.gdoc"), DriveError::WebOnly));
    assert!(matches!(error("docs"), DriveError::NotFound));
    assert!(matches!(error("missing"), DriveError::NotFound));
    assert!(matches!(error("../a.txt"), DriveError::InvalidPath));
    assert_only_on_the_web(&f);
}

#[test]
fn shares_are_listed_without_a_download_and_a_link_has_no_name() {
    let f = Fixture::new(&[("a.gdoc", "x")]);
    f.remote.set_web_only("a.gdoc");
    f.remote.set_shares(
        "a.gdoc",
        &[
            (ShareKind::Person, Access::Edit, Some("Bob")),
            (ShareKind::PublicLink, Access::View, Some("s3cret")),
        ],
    );
    f.refresh();
    f.events();
    let shares = f.drive.shares("a.gdoc").unwrap();
    let names: Vec<_> = shares.iter().map(|share| share.name.as_deref()).collect();
    assert_eq!(names, [Some("Bob"), None]);
    assert!(f.events().is_empty());
    assert_eq!(f.remote.fetches(), 0);
}

#[test]
fn a_share_with_an_unusable_name_is_refused_and_not_repeated() {
    let f = Fixture::new(&[("a.txt", "one")]);
    let set = |name: &str| {
        let good = (ShareKind::Person, Access::View, Some("Bob"));
        let bad = (ShareKind::Group, Access::View, Some(name));
        f.remote.set_shares("a.txt", &[good, bad]);
    };
    set(&"x".repeat(1024));
    assert_eq!(f.drive.shares("a.txt").unwrap().len(), 2);
    for bad in [format!("s3cret{}", "x".repeat(1019)), "s3cret\n".to_owned()] {
        set(&bad);
        let error = f.drive.shares("a.txt").unwrap_err();
        assert!(
            matches!(error, DriveError::Engine(EngineError::Other(_))),
            "{error:?}"
        );
        assert!(!format!("{error} {error:?}").contains("s3cret"));
    }
}

#[test]
fn listing_versions_does_not_wait_for_a_transfer() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.remote.set_versions("a.txt", &[("v1", 1, 3)]);
    let drive = Arc::new(Drive::new(&f.dir.path().join("root"), f.remote.clone()).unwrap());
    let (send, answer) = mpsc::channel();
    let during = drive.clone();
    f.remote.during_next_fetch(move || {
        let (done, wait) = mpsc::channel();
        std::thread::spawn(move || done.send(ids(&during, "a.txt")));
        send.send(wait.recv_timeout(Duration::from_secs(10)))
            .unwrap();
    });
    drive.pin("a.txt", &|_| {}).unwrap();
    assert_eq!(answer.recv().unwrap().unwrap(), ["v1"]);
}

#[test]
fn listing_shares_does_not_wait_for_a_transfer() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.remote
        .set_shares("a.txt", &[(ShareKind::Group, Access::View, Some("Staff"))]);
    let drive = Arc::new(Drive::new(&f.dir.path().join("root"), f.remote.clone()).unwrap());
    let (send, answer) = mpsc::channel();
    let during = drive.clone();
    f.remote.during_next_fetch(move || {
        let (done, wait) = mpsc::channel();
        std::thread::spawn(move || done.send(during.shares("a.txt").map(|shares| shares.len())));
        send.send(wait.recv_timeout(Duration::from_secs(10)))
            .unwrap();
    });
    drive.pin("a.txt", &|_| {}).unwrap();
    assert_eq!(answer.recv().unwrap().unwrap().unwrap(), 1);
}

/// What a stand-in holds.
const STAND_IN: &str = "Tuna Cloud Drives: this item opens in a web browser.\n";
const BESIDE: &str = "a.gdoc.tuna-web";

/// Asserts that `a.gdoc` is web-only and that nothing is on disk for it but its
/// stand-in, if a listing has made one: not even a temporary file.
fn assert_only_on_the_web(f: &Fixture) {
    assert_eq!(f.state("a.gdoc"), ItemState::WebOnly);
    assert!(
        f.names().iter().all(|name| name == BESIDE),
        "{:?}",
        f.names()
    );
}

/// A drive with the web-only item `a.gdoc`, listed once.
fn web_only() -> Fixture {
    let f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.remote.set_web_only("a.gdoc");
    f.remote.set_web_url("a.gdoc", "https://drive.example/a");
    f.refresh();
    f
}

#[test]
fn a_listing_puts_a_stand_in_beside_a_web_only_item() {
    let f = Fixture::new(&[("docs/a.gdoc", "bytes")]);
    f.remote.set_web_only("docs/a.gdoc");
    f.remote
        .set_web_url("docs/a.gdoc", "https://drive.example/a");
    f.refresh();
    assert_eq!(f.read("docs/a.gdoc.tuna-web"), STAND_IN);
    assert!(!f.local("docs/a.gdoc").exists());
    assert_eq!(f.state("docs/a.gdoc.tuna-web"), ItemState::WebOnly);
    assert_eq!(
        f.drive.web_url("docs/a.gdoc.tuna-web").unwrap(),
        "https://drive.example/a"
    );
}

#[test]
fn a_stand_in_is_never_uploaded_and_neither_pinned_nor_freed() {
    let f = web_only();
    for _ in 0..2 {
        f.sync();
    }
    assert!(matches!(f.pin(BESIDE), Err(DriveError::WebOnly)));
    assert!(matches!(f.free(BESIDE), Err(DriveError::WebOnly)));
    f.sync();
    assert_eq!(f.remote.paths(), ["a.gdoc"]);
    assert_eq!(f.remote.fetches(), 0);
    assert_eq!(f.names(), [BESIDE]);
    assert_eq!(f.read(BESIDE), STAND_IN);
    assert_eq!(f.status(), (Overall::UpToDate, 0));
}

#[test]
fn a_stand_in_is_not_counted_as_unsynced() {
    let f = web_only();
    assert_eq!(f.drive.unsynced_files(), Some(0));
    // Edited, it is an ordinary file of the user's.
    fs::write(f.local(BESIDE), "my notes").unwrap();
    assert_eq!(f.drive.unsynced_files(), Some(1));
}

#[test]
fn what_is_already_at_the_name_of_a_stand_in_is_left_alone() {
    // A local file, which syncs as any other.
    let f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.remote.set_web_only("a.gdoc");
    f.write(BESIDE, "mine");
    f.sync();
    assert_eq!(f.read(BESIDE), "mine");
    assert_eq!(f.remote.read(BESIDE).unwrap(), "mine");

    // A symlink, which is not followed.
    let f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.remote.set_web_only("a.gdoc");
    let outside = f.dir.path().join("outside");
    symlink(&outside, f.local(BESIDE)).unwrap();
    f.sync();
    assert!(!outside.exists());
    assert!(f.local(BESIDE).is_symlink());

    // A file or folder of the remote.
    for theirs in [BESIDE.to_owned(), format!("{BESIDE}/b.txt")] {
        let f = Fixture::new(&[("a.gdoc", "bytes"), (&theirs, "theirs")]);
        f.remote.set_web_only("a.gdoc");
        f.sync();
        assert!(!f.local(BESIDE).is_file(), "{theirs}");
        f.pin(&theirs).unwrap();
        assert_eq!(f.read(&theirs), "theirs");
    }

    // A name too long for the suffix.
    let long = "x".repeat(250);
    let f = Fixture::new(&[(&long, "bytes")]);
    f.remote.set_web_only(&long);
    f.sync();
    assert!(f.names().is_empty(), "{:?}", f.names());
}

#[test]
fn a_stand_in_gives_way_to_a_remote_file_of_its_name_without_a_conflict() {
    let f = web_only();
    f.remote.write(BESIDE, "theirs");
    f.events();
    f.sync();
    assert!(f.names().is_empty(), "{:?}", f.names());
    assert!(!f
        .events()
        .iter()
        .any(|event| matches!(event, Event::Conflict { .. })));
    f.pin(BESIDE).unwrap();
    assert_eq!(f.read(BESIDE), "theirs");
    assert_eq!(f.remote.read(BESIDE).unwrap(), "theirs");
}

#[test]
fn a_stand_in_goes_when_its_item_goes_or_becomes_a_file() {
    for gone in [true, false] {
        let f = web_only();
        if gone {
            f.remote.remove("a.gdoc");
        } else {
            f.remote.write("a.gdoc", "bytes");
        }
        f.sync();
        assert!(f.names().is_empty(), "{gone}: {:?}", f.names());
        assert!(!f.remote.paths().contains(&BESIDE.to_owned()));
    }
}

#[test]
fn a_folder_made_for_a_stand_in_does_not_block_a_later_remote_file() {
    for item in ["docs/a.gdoc", "docs/old/a.gdoc"] {
        let f = Fixture::new(&[(item, "bytes")]);
        f.remote.set_web_only(item);
        f.sync();
        f.remote.remove(item);
        f.remote.write("docs", "theirs");
        f.sync();
        f.pin("docs").unwrap();
        assert_eq!(f.read("docs"), "theirs", "{item}");
    }
}

#[test]
fn a_folder_of_stand_ins_goes_with_its_remote_folder() {
    let f = Fixture::new(&[("docs/old/a.gdoc", "bytes"), ("keep/b.gdoc", "bytes")]);
    for item in ["docs/old/a.gdoc", "keep/b.gdoc"] {
        f.remote.set_web_only(item);
    }
    f.sync();
    f.write("keep/mine.txt", "mine");
    f.remote.remove("docs/old/a.gdoc");
    f.remote.remove("keep/b.gdoc");
    f.sync();
    assert_eq!(f.names(), ["keep"]);
    assert_eq!(f.read("keep/mine.txt"), "mine");
}

/// The stand-in may be gone before its folder is: an empty folder where the
/// remote has a file goes too.
#[test]
fn an_empty_folder_in_the_place_of_a_remote_file_is_removed() {
    let f = Fixture::new(&[("docs/old/a.gdoc", "bytes")]);
    f.remote.set_web_only("docs/old/a.gdoc");
    f.sync();
    fs::remove_file(f.local("docs/old/a.gdoc.tuna-web")).unwrap();
    f.remote.remove("docs/old/a.gdoc");
    f.remote.write("docs", "theirs");
    f.sync();
    f.pin("docs").unwrap();
    assert_eq!(f.read("docs"), "theirs");
}

#[test]
fn a_stand_in_stays_while_the_listing_fails() {
    let f = web_only();
    f.remote.remove("a.gdoc");
    f.remote.set_offline(true);
    assert!(f.drive.sync(&|_| {}).is_err());
    f.remote.set_offline(false);
    f.remote.set_failure(Some("broken"));
    assert!(f.drive.sync(&|_| {}).is_err());
    assert_eq!(f.names(), [BESIDE]);
}

#[test]
fn an_edited_stand_in_is_kept_as_an_ordinary_file() {
    let f = web_only();
    f.write(BESIDE, "my notes");
    f.sync();
    assert_eq!(f.remote.read(BESIDE).unwrap(), "my notes");
    f.remote.write("a.gdoc", "bytes");
    f.sync();
    assert_eq!(f.read(BESIDE), "my notes");
    assert_eq!(f.state(BESIDE), ItemState::Synced);
}

/// Other suffixes and contents are none of ours.
#[test]
fn only_the_marker_under_the_suffix_is_a_stand_in() {
    let f = Fixture::new(&[]);
    f.write("a.txt", STAND_IN);
    f.write("b.tuna-web", "not the marker");
    f.sync();
    assert_eq!(f.remote.paths(), ["a.txt", "b.tuna-web"]);
}

#[test]
fn a_web_only_item_is_never_downloaded() {
    let f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.events();
    f.remote.set_web_only("a.gdoc");
    f.remote.set_web_url("a.gdoc", "https://drive.example/a");
    f.refresh();
    assert_eq!(f.events(), [changed("a.gdoc", ItemState::WebOnly)]);
    f.sync();
    assert_only_on_the_web(&f);

    assert!(matches!(f.pin("a.gdoc"), Err(DriveError::WebOnly)));
    assert_only_on_the_web(&f);
    let opened = f.drive.open("a.gdoc", &|event| f.record(event));
    assert!(matches!(opened, Err(DriveError::WebOnly)));
    assert_only_on_the_web(&f);
    assert_eq!(f.events(), []);
    assert_eq!(
        f.drive.web_url("a.gdoc").unwrap(),
        "https://drive.example/a"
    );

    // The refused pin was not set: as an ordinary file it is a placeholder.
    f.remote.write("a.gdoc", "bytes");
    f.sync();
    assert_eq!(f.state("a.gdoc"), ItemState::OnlineOnly);
    assert!(f.names().is_empty());
}

#[test]
fn an_item_that_becomes_web_only_after_the_listing_leaves_no_file() {
    // Noticed by the revision query, then by the fetch.
    for by_fetch in [false, true] {
        for open in [false, true] {
            let f = Fixture::new(&[("a.gdoc", "bytes")]);
            let remote = f.remote.clone();
            let change = move || remote.set_web_only("a.gdoc");
            if by_fetch {
                f.remote.during_next_fetch(change);
            } else {
                f.remote.during_next_revision(change);
            }
            let result = if open {
                f.drive.open("a.gdoc", &|_| {}).map(drop)
            } else {
                f.pin("a.gdoc")
            };
            assert!(matches!(result, Err(DriveError::WebOnly)), "{result:?}");
            assert_only_on_the_web(&f);
        }
    }
}

#[test]
fn a_pinned_item_that_becomes_web_only_during_a_sync_is_not_a_failure() {
    let f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.pin("a.gdoc").unwrap();
    fs::remove_file(f.local("a.gdoc")).unwrap();
    let remote = f.remote.clone();
    f.remote
        .during_next_fetch(move || remote.set_web_only("a.gdoc"));
    f.sync();
    assert_only_on_the_web(&f);
    f.sync();
    assert_only_on_the_web(&f);

    // Its old pin still holds once there is something to download.
    f.remote.write("a.gdoc", "new");
    f.sync();
    assert_eq!(f.state("a.gdoc"), ItemState::Synced);
    assert_eq!(f.read("a.gdoc"), "new");
}

#[test]
fn free_up_space_drops_the_old_pin_of_a_web_only_item() {
    let f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.pin("a.gdoc").unwrap();
    fs::remove_file(f.local("a.gdoc")).unwrap();
    f.remote.set_web_only("a.gdoc");
    f.sync();
    f.free("a.gdoc").unwrap();
    assert_only_on_the_web(&f);
    f.remote.write("a.gdoc", "new");
    f.sync();
    assert_eq!(f.state("a.gdoc"), ItemState::OnlineOnly);
    assert!(f.names().is_empty());
}

#[test]
fn a_local_file_in_the_place_of_a_web_only_item_is_kept() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Before {
        Untracked,
        Opened,
        Pinned,
    }
    for before in [Before::Untracked, Before::Opened, Before::Pinned] {
        for content in ["bytes", "edited"] {
            let case = format!("{before:?}, {content}");
            let f = Fixture::new(&[("a.gdoc", "bytes")]);
            match before {
                Before::Untracked => {}
                Before::Opened => drop(f.drive.open("a.gdoc", &|_| {}).unwrap()),
                Before::Pinned => f.pin("a.gdoc").unwrap(),
            }
            f.write("a.gdoc", content);
            f.remote.set_web_only("a.gdoc");
            for _ in 0..2 {
                let report = f.drive.sync(&|_| {}).unwrap();
                assert!(
                    matches!(report.failed.as_slice(), [(path, DriveError::WebOnly)] if path == "a.gdoc"),
                    "{case}: {:?}",
                    report.failed
                );
                assert!(matches!(f.pin("a.gdoc"), Err(DriveError::WebOnly)));
                assert!(f.free("a.gdoc").is_err(), "{case}");
                assert_eq!(f.state("a.gdoc"), ItemState::Error, "{case}");
                assert_eq!(f.names(), ["a.gdoc", BESIDE], "{case}");
                assert_eq!(f.read("a.gdoc"), content, "{case}");
                assert_eq!(f.remote.read("a.gdoc").unwrap(), "bytes", "{case}");
            }

            // An ordinary file again: syncs, and keeps a local edit.
            f.remote.write("a.gdoc", "new");
            f.refresh();
            assert_eq!(f.state("a.gdoc"), ItemState::Syncing, "{case}");
            f.sync();
            assert_eq!(f.state("a.gdoc"), ItemState::Synced, "{case}");
            assert_eq!(f.read("a.gdoc"), "new", "{case}");
            if content == "edited" {
                assert_eq!(f.read("a (conflicted copy).gdoc"), "edited", "{case}");
            }
        }
    }
}

#[test]
fn free_up_space_notices_that_a_file_became_web_only() {
    let f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.pin("a.gdoc").unwrap();
    f.remote.set_web_only("a.gdoc");
    f.events();
    assert!(matches!(f.free("a.gdoc"), Err(DriveError::WebOnly)));
    assert_eq!(f.events(), [changed("a.gdoc", ItemState::Error)]);
    assert_eq!(f.read("a.gdoc"), "bytes");
}

#[test]
fn an_upload_to_an_item_that_became_web_only_keeps_the_local_file() {
    let f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.pin("a.gdoc").unwrap();
    f.write("a.gdoc", "edited");
    let remote = f.remote.clone();
    f.remote
        .before_next_upload(move || remote.set_web_only("a.gdoc"));
    let report = f.drive.sync(&|_| {}).unwrap();
    assert!(
        matches!(report.failed.as_slice(), [(_, DriveError::WebOnly)]),
        "{:?}",
        report.failed
    );
    assert_eq!(f.state("a.gdoc"), ItemState::Error);
    assert_eq!(f.names(), ["a.gdoc"]);
    assert_eq!(f.read("a.gdoc"), "edited");
    assert_eq!(f.remote.read("a.gdoc").unwrap(), "bytes");
}

/// As for an ordinary remote file: there can be no folder in its place.
#[test]
fn a_new_file_below_a_web_only_item_is_not_uploaded() {
    let f = Fixture::new(&[("a.gdoc", "bytes")]);
    f.remote.set_web_only("a.gdoc");
    fs::create_dir(f.local("a.gdoc")).unwrap();
    f.write("a.gdoc/new.txt", "mine");
    let report = f.drive.sync(&|_| {}).unwrap();
    assert!(
        report
            .failed
            .iter()
            .any(|(path, _)| path == "a.gdoc/new.txt"),
        "{:?}",
        report.failed
    );
    assert_eq!(f.remote.paths(), ["a.gdoc"]);
    assert_eq!(f.read("a.gdoc/new.txt"), "mine");
}

#[test]
fn a_paused_sync_transfers_nothing_and_the_next_one_catches_up() {
    let f = Fixture::new(&[("a.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.remote.write("a.txt", "two");
    f.refresh();
    f.write("new.txt", "mine");
    f.drive.set_paused(true);
    assert_eq!(f.status(), (Overall::Paused, 1));
    // Not even contacted: a failing service is not noticed.
    f.remote.set_failure(Some("quota"));
    f.events();
    let report = f.drive.sync(&|event| f.record(event)).unwrap();
    assert!(report.paused);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(f.events(), []);
    f.remote.set_failure(None);
    assert_eq!(f.read("a.txt"), "one");
    assert_eq!(f.remote.paths(), ["a.txt"]);

    // Resuming starts nothing by itself.
    f.drive.set_paused(false);
    assert_eq!(f.status(), (Overall::Syncing, 1));
    assert_eq!(f.read("a.txt"), "one");
    let report = f.drive.sync(&|_| {}).unwrap();
    assert!(!report.paused);
    assert_eq!(f.read("a.txt"), "two");
    assert_eq!(f.remote.read("new.txt").unwrap(), "mine");
    assert_eq!(f.status(), (Overall::UpToDate, 0));
}

#[test]
fn a_pause_during_a_sync_stops_before_the_next_file() {
    let f = Fixture::new(&[("a.txt", "one"), ("b.txt", "one")]);
    f.pin("a.txt").unwrap();
    f.pin("b.txt").unwrap();
    f.remote.write("a.txt", "two");
    f.remote.write("b.txt", "two");
    let drive = Arc::new(f.drive);
    let during = drive.clone();
    f.remote.during_next_fetch(move || during.set_paused(true));
    let report = drive.sync(&|_| {}).unwrap();
    assert!(report.paused);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let read = |name| fs::read_to_string(f.dir.path().join("root").join(name)).unwrap();
    assert_eq!((read("a.txt"), read("b.txt")), ("two".into(), "one".into()));
    let status = drive.status();
    assert_eq!((status.state, status.files), (Overall::Paused, 1));

    drive.set_paused(false);
    assert!(!drive.sync(&|_| {}).unwrap().paused);
    assert_eq!(read("b.txt"), "two");
}

#[test]
fn explicit_requests_work_while_paused() {
    let f = Fixture::new(&[("a.txt", "one"), ("b.txt", "two")]);
    f.drive.set_paused(true);
    f.pin("a.txt").unwrap();
    assert_eq!(f.read("a.txt"), "one");
    drop(f.drive.open("b.txt", &|_| {}).unwrap());
    assert_eq!(f.read("b.txt"), "two");
    f.free("a.txt").unwrap();
    assert_eq!(f.names(), ["b.txt"]);
    assert_eq!(f.status(), (Overall::Paused, 0));
}

#[test]
fn the_status_answers_during_a_transfer() {
    let f = Fixture::new(&[("a.txt", "one")]);
    let drive = Arc::new(f.drive);
    let (send, answer) = mpsc::channel();
    let during = drive.clone();
    f.remote.during_next_fetch(move || {
        let (done, wait) = mpsc::channel();
        std::thread::spawn(move || done.send(during.status()).unwrap());
        send.send(wait.recv_timeout(Duration::from_secs(10)))
            .unwrap();
    });
    drive.pin("a.txt", &|_| {}).unwrap();
    let status = answer.recv().unwrap().unwrap();
    assert_eq!((status.state, status.files), (Overall::Syncing, 1));
    assert_eq!(drive.status().state, Overall::UpToDate);
}

#[test]
fn the_status_tells_errors_and_offline_until_they_are_over() {
    let f = Fixture::new(&[("a.txt", "one"), ("b.txt", "two")]);
    f.pin("a.txt").unwrap();
    assert_eq!(f.status(), (Overall::UpToDate, 0));

    // Offline, with a change still waiting.
    f.remote.write("a.txt", "newer");
    f.refresh();
    f.remote.set_offline(true);
    assert!(f.drive.sync(&|_| {}).is_err());
    assert_eq!(f.status(), (Overall::Offline, 1));
    f.remote.set_offline(false);
    f.sync();
    assert_eq!(f.status(), (Overall::UpToDate, 0));

    // A listing that fails, which no file's state shows. Being offline
    // afterwards replaces it, and a listing that works ends both.
    f.remote.set_failure(Some("quota"));
    assert!(f.drive.refresh(&|_| {}).is_err());
    assert_eq!(f.status(), (Overall::Error, 0));
    f.remote.set_failure(None);
    f.remote.set_offline(true);
    assert!(f.drive.refresh(&|_| {}).is_err());
    assert_eq!(f.status(), (Overall::Offline, 0));
    f.remote.set_offline(false);
    f.refresh();
    assert_eq!(f.status(), (Overall::UpToDate, 0));

    // One file that fails, until it works.
    f.remote.set_failure(Some("quota"));
    assert!(f.pin("b.txt").is_err());
    assert_eq!(f.status(), (Overall::Error, 0));
    // An error comes before offline, and a pause before both.
    f.remote.set_offline(true);
    assert!(f.pin("a.txt").is_err());
    assert_eq!(f.status(), (Overall::Error, 0));
    f.drive.set_paused(true);
    assert_eq!(f.status(), (Overall::Paused, 0));
    f.drive.set_paused(false);
    f.remote.set_offline(false);
    f.remote.set_failure(None);
    f.pin("b.txt").unwrap();
    assert_eq!(f.status(), (Overall::UpToDate, 0));
}

/// Such a file has no record, so no state of its own to show it.
#[test]
fn a_new_file_that_cannot_be_uploaded_is_an_error_in_the_status() {
    let f = Fixture::new(&[]);
    f.write("new.txt", "mine");
    let remote = f.remote.clone();
    f.remote
        .during_next_revision(move || remote.set_failure(Some("quota")));
    assert_eq!(f.drive.sync(&|_| {}).unwrap().failed.len(), 1);
    assert_eq!(f.status(), (Overall::Error, 0));
    f.remote.set_failure(None);

    // A sync cut short before the file does not take the error back.
    f.drive.set_paused(true);
    assert!(f.drive.sync(&|_| {}).unwrap().paused);
    f.drive.set_paused(false);
    assert_eq!(f.status(), (Overall::Error, 0));
    f.sync();
    assert_eq!(f.status(), (Overall::UpToDate, 0));
}

fn restore(f: &Fixture, path: &str, id: &str) -> Result<(), DriveError> {
    f.drive.restore_version(path, id, &|event| f.record(event))
}

/// `a.txt` at "two", with the earlier version `v1` holding "one".
fn with_an_earlier_version() -> Fixture {
    let f = Fixture::new(&[("a.txt", "two")]);
    f.remote.add_version("a.txt", "v1", 1_700_000_000, "one");
    f
}

#[test]
fn restoring_a_version_of_a_placeholder_downloads_nothing() {
    let f = with_an_earlier_version();
    restore(&f, "a.txt", "v1").unwrap();
    assert_eq!(f.remote.read("a.txt").unwrap(), "one");
    assert_eq!(f.state("a.txt"), ItemState::OnlineOnly);
    assert_eq!(f.remote.fetches(), 0);
    assert!(f.names().is_empty());
    // The replaced content is an earlier version now.
    assert_eq!(f.drive.versions("a.txt").unwrap().len(), 2);
}

#[test]
fn restoring_a_version_updates_the_local_file_and_keeps_the_pin() {
    let f = with_an_earlier_version();
    f.pin("a.txt").unwrap();
    f.events();
    // What a person asks for works while paused.
    f.drive.set_paused(true);
    restore(&f, "a.txt", "v1").unwrap();
    assert_eq!(f.read("a.txt"), "one");
    assert_eq!(f.remote.read("a.txt").unwrap(), "one");
    assert_eq!(f.names(), ["a.txt"]);
    assert_eq!(f.state("a.txt"), ItemState::Synced);
    assert_eq!(
        f.events(),
        [
            changed("a.txt", ItemState::Syncing),
            changed("a.txt", ItemState::Synced)
        ]
    );
    // Still pinned: a deleted local file comes back.
    f.drive.set_paused(false);
    fs::remove_file(f.local("a.txt")).unwrap();
    f.sync();
    assert_eq!(f.read("a.txt"), "one");
}

#[test]
fn a_restore_over_unsynced_changes_is_refused() {
    for remote_changed in [false, true] {
        let f = with_an_earlier_version();
        f.pin("a.txt").unwrap();
        if remote_changed {
            f.remote.write("a.txt", "three");
        } else {
            f.write("a.txt", "edited");
        }
        let before = (f.read("a.txt"), f.remote.read("a.txt"));
        assert!(matches!(
            restore(&f, "a.txt", "v1"),
            Err(DriveError::Unsynced)
        ));
        assert_eq!((f.read("a.txt"), f.remote.read("a.txt")), before);
    }
    // A local file that was never synced, where the remote has the name.
    let f = with_an_earlier_version();
    f.write("a.txt", "two");
    assert!(matches!(
        restore(&f, "a.txt", "v1"),
        Err(DriveError::Unsynced)
    ));
    assert_eq!(f.remote.read("a.txt").unwrap(), "two");
}

#[test]
fn a_restore_of_a_held_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "another account's").unwrap();
    let remote = MockRemote::with(&[("a.txt", "two")]);
    remote.add_version("a.txt", "v1", 1_700_000_000, "one");
    let drive = Drive::new(dir.path(), remote.clone()).unwrap();
    assert!(matches!(
        drive.restore_version("a.txt", "v1", &|_| {}),
        Err(DriveError::Held)
    ));
    assert_eq!(remote.read("a.txt").unwrap(), "two");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "another account's"
    );
}

#[test]
fn a_restore_that_cannot_be_made_is_told_apart() {
    let f = Fixture::new(&[("a.txt", "two"), ("docs/b.txt", "b"), ("c.gdoc", "x")]);
    f.remote.add_version("a.txt", "v1", 1_700_000_000, "one");
    f.remote.set_web_only("c.gdoc");
    let long = "x".repeat(1025);
    for id in ["s3cret", "", "s3cret\n", &long] {
        let error = restore(&f, "a.txt", id).unwrap_err();
        assert!(matches!(error, DriveError::NotFound), "{id:?}: {error:?}");
        assert!(!format!("{error} {error:?}").contains("s3cret"));
    }
    assert!(matches!(
        restore(&f, "docs/b.txt", "v1"),
        Err(DriveError::NoVersions)
    ));
    assert!(matches!(
        restore(&f, "c.gdoc", "v1"),
        Err(DriveError::WebOnly)
    ));
    for path in ["missing", "docs"] {
        assert!(matches!(restore(&f, path, "v1"), Err(DriveError::NotFound)));
    }
    assert!(matches!(
        restore(&f, "../up", "v1"),
        Err(DriveError::InvalidPath)
    ));
    f.remote.set_offline(true);
    assert!(matches!(
        restore(&f, "a.txt", "v1"),
        Err(DriveError::Engine(EngineError::Offline))
    ));
    f.remote.set_offline(false);
    assert_eq!(f.remote.read("a.txt").unwrap(), "two");
}

#[test]
fn a_remote_change_during_a_restore_refuses_it() {
    let f = with_an_earlier_version();
    f.pin("a.txt").unwrap();
    let remote = f.remote.clone();
    f.remote
        .during_next_restore(move || remote.write("a.txt", "three"));
    assert!(matches!(
        restore(&f, "a.txt", "v1"),
        Err(DriveError::Engine(EngineError::RevisionMismatch))
    ));
    assert_eq!(f.remote.read("a.txt").unwrap(), "three");
    assert_eq!(f.read("a.txt"), "two");
}

#[test]
fn a_save_during_a_restore_becomes_a_conflict_copy() {
    let f = with_an_earlier_version();
    f.pin("a.txt").unwrap();
    let file = f.local("a.txt");
    f.remote
        .during_next_restore(move || fs::write(file, "saved meanwhile").unwrap());
    restore(&f, "a.txt", "v1").unwrap();
    assert_eq!(f.read("a.txt"), "one");
    assert_eq!(f.read("a (conflicted copy).txt"), "saved meanwhile");
    assert_eq!(f.remote.read("a.txt").unwrap(), "one");
    assert!(f.events().contains(&Event::Conflict {
        path: "a.txt".into(),
        copy: "a (conflicted copy).txt".into()
    }));
}

#[test]
fn a_restore_whose_download_fails_is_fetched_by_a_later_sync() {
    let f = with_an_earlier_version();
    f.pin("a.txt").unwrap();
    let remote = f.remote.clone();
    f.remote.during_next_fetch(move || remote.set_offline(true));
    assert!(matches!(
        restore(&f, "a.txt", "v1"),
        Err(DriveError::Engine(EngineError::Offline))
    ));
    assert_eq!(f.remote.read("a.txt").unwrap(), "one");
    assert_eq!(f.read("a.txt"), "two");
    assert_eq!(f.names(), ["a.txt"]);
    assert_eq!(f.state("a.txt"), ItemState::Syncing);
    f.remote.set_offline(false);
    f.sync();
    assert_eq!(f.read("a.txt"), "one");
    assert_eq!(f.remote.read("a.txt").unwrap(), "one");
    assert_eq!(f.names(), ["a.txt"]);
}
