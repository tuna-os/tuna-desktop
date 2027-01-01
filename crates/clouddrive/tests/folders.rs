//! Keeping and freeing whole folders, without D-Bus.

mod support;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use support::MockRemote;
use tuna_clouddrive::drive::{Drive, DriveError, ItemState};

struct Fixture {
    dir: tempfile::TempDir,
    remote: Arc<MockRemote>,
    /// `None` while the drive is stopped.
    drive: Option<Drive>,
}

impl Fixture {
    /// A drive that has listed `files` once.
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

    fn start(&mut self) {
        let path = |name| self.dir.path().join(name);
        let (root, store) = (path("root"), path("store.json"));
        let drive = Drive::with_store(&root, self.remote.clone(), &store, "mock").unwrap();
        self.drive = Some(drive);
    }

    fn restart(&mut self) {
        self.drive = None;
        self.start();
        assert_eq!(self.drive().rejected_store(), None);
    }

    fn drive(&self) -> &Drive {
        self.drive.as_ref().unwrap()
    }

    fn local(&self, path: &str) -> PathBuf {
        self.dir.path().join("root").join(path)
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.local(path)).unwrap()
    }

    fn write(&self, path: &str, content: &str) {
        fs::create_dir_all(self.local(path).parent().unwrap()).unwrap();
        fs::write(self.local(path), content).unwrap();
    }

    fn stored(&self) -> String {
        fs::read_to_string(self.dir.path().join("store.json")).unwrap()
    }

    /// A folder in the store's place, so that it cannot be saved.
    fn break_store(&self) {
        let store = self.dir.path().join("store.json");
        fs::rename(&store, store.with_extension("kept")).unwrap();
        fs::create_dir(&store).unwrap();
    }

    fn mend_store(&self) {
        let store = self.dir.path().join("store.json");
        fs::remove_dir(&store).unwrap();
        fs::rename(store.with_extension("kept"), &store).unwrap();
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

    fn state(&self, path: &str) -> ItemState {
        self.drive().state(path).unwrap()
    }

    fn pinned(&self) -> Vec<String> {
        self.drive().pinned()
    }
}

const FILES: &[(&str, &str)] = &[("d/a.txt", "one"), ("d/e/b.txt", "two"), ("f.txt", "three")];

#[test]
fn pin_of_a_folder_downloads_every_file_below_it() {
    let f = Fixture::new(FILES);
    f.pin("d").unwrap();
    assert_eq!(f.read("d/a.txt"), "one");
    assert_eq!(f.read("d/e/b.txt"), "two");
    assert!(!f.local("f.txt").exists());
    assert_eq!(f.pinned(), ["d", "d/a.txt", "d/e/b.txt"]);
    assert_eq!(f.drive().pinned_files(), ["d/a.txt", "d/e/b.txt"]);
}

#[test]
fn the_root_and_an_unknown_folder_are_not_pinned() {
    let f = Fixture::new(FILES);
    assert!(matches!(f.pin(""), Err(DriveError::InvalidPath)));
    assert!(matches!(f.pin("nowhere"), Err(DriveError::NotFound)));
    assert!(f.pinned().is_empty());
}

#[test]
fn a_folder_that_cannot_be_confirmed_changes_nothing() {
    let f = Fixture::new(FILES);
    let stored = f.stored();
    f.remote.set_offline(true);
    assert!(f.pin("d").is_err());
    assert!(f.pinned().is_empty());
    assert_eq!(f.stored(), stored);
    // Gone from the server since the last listing, and never on disk.
    f.remote.set_offline(false);
    f.remote.remove("d/a.txt");
    f.remote.remove("d/e/b.txt");
    assert!(matches!(f.pin("d"), Err(DriveError::NotFound)));
    assert!(f.pinned().is_empty());
}

#[test]
fn a_file_added_later_under_a_pinned_folder_is_kept() {
    let f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.remote.write("d/e/new.txt", "remote");
    f.write("d/local.txt", "local");
    f.sync();
    assert_eq!(f.read("d/e/new.txt"), "remote");
    assert_eq!(f.remote.read("d/local.txt").unwrap(), "local");
    for path in ["d/e/new.txt", "d/local.txt"] {
        assert!(f.pinned().contains(&path.to_owned()), "{path}");
    }
}

#[test]
fn a_single_file_freed_under_a_pinned_folder_stays_freed() {
    let mut f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.free("d/a.txt").unwrap();
    for _ in 0..2 {
        f.sync();
        assert_eq!(f.state("d/a.txt"), ItemState::OnlineOnly);
        assert_eq!(f.pinned(), ["d", "d/e/b.txt"]);
        f.restart();
    }
}

#[test]
fn free_of_a_folder_keeps_an_unsynced_file_and_frees_the_rest() {
    let mut f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.write("d/a.txt", "mine");
    assert!(matches!(f.free("d"), Err(DriveError::Unsynced)));
    assert_eq!(f.read("d/a.txt"), "mine");
    assert!(!f.local("d/e/b.txt").exists());
    // The kept file keeps its own flag, the folder has none.
    assert_eq!(f.pinned(), ["d/a.txt"]);
    f.remote.write("d/new.txt", "new");
    f.restart();
    f.sync();
    assert!(!f.local("d/new.txt").exists());
    assert!(!f.local("d/e/b.txt").exists());
}

#[test]
fn free_of_a_folder_drops_the_pins_above_and_below_it() {
    let f = Fixture::new(&[("d/e/g/b.txt", "two"), ("d/a.txt", "one")]);
    f.pin("d/e/g").unwrap();
    f.pin("d").unwrap();
    f.free("d/e").unwrap();
    // A file elsewhere under the former parent pin keeps its flag.
    assert_eq!(f.pinned(), ["d/a.txt"]);
    assert_eq!(f.read("d/a.txt"), "one");
    assert!(!f.local("d/e/g/b.txt").exists());
}

#[test]
fn a_folder_pin_survives_a_restart_and_works_offline() {
    let mut f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.restart();
    assert_eq!(f.pinned(), ["d", "d/a.txt", "d/e/b.txt"]);
    f.remote.write("d/new.txt", "new");
    f.sync();
    assert_eq!(f.read("d/new.txt"), "new");
    f.remote.set_offline(true);
    assert_eq!(f.read("d/a.txt"), "one");
}

#[test]
fn a_failed_download_keeps_the_pins_for_a_later_sync() {
    let mut f = Fixture::new(FILES);
    let remote = f.remote.clone();
    f.remote.during_next_fetch(move || remote.set_offline(true));
    assert!(f.pin("d").is_err());
    assert_eq!(f.pinned(), ["d", "d/a.txt", "d/e/b.txt"]);
    assert!(!f.local("d/a.txt").exists());
    f.remote.set_offline(false);
    f.restart();
    f.sync();
    assert_eq!(f.read("d/a.txt"), "one");
}

#[test]
fn a_held_file_in_a_pinned_folder_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir_all(root.join("d")).unwrap();
    fs::write(root.join("d/a.txt"), "theirs").unwrap();
    fs::write(root.join("d/only.txt"), "local").unwrap();
    let remote = MockRemote::with(FILES);
    let drive = Drive::new(&root, remote.clone()).unwrap();
    drive.refresh(&|_| {}).unwrap();
    assert!(matches!(drive.pin("d", &|_| {}), Err(DriveError::Held)));
    assert_eq!(fs::read_to_string(root.join("d/a.txt")).unwrap(), "theirs");
    assert_eq!(
        fs::read_to_string(root.join("d/only.txt")).unwrap(),
        "local"
    );
    assert_eq!(remote.read("d/a.txt").unwrap(), "one");
    assert_eq!(remote.read("d/only.txt"), None);
    assert_eq!(drive.pinned(), ["d", "d/e/b.txt"]);
    assert_eq!(fs::read_dir(root.join("d")).unwrap().count(), 3);
    // A later listing does not pin a held file either, also a new record's.
    remote.write("d/only.txt", "theirs");
    drive.refresh(&|_| {}).unwrap();
    assert_eq!(drive.pinned(), ["d", "d/e/b.txt"]);
    // One found to be the remote's is kept by the same sync.
    fs::write(root.join("d/a.txt"), "one").unwrap();
    drive.sync(&|_| {}).unwrap();
    assert_eq!(drive.pinned(), ["d", "d/a.txt", "d/e/b.txt"]);
    // Once the hold is lifted, the file is kept like the others.
    drive.accept_local_files().unwrap();
    assert!(drive.sync(&|_| {}).unwrap().failed.is_empty());
    assert!(drive.pinned().contains(&"d/only.txt".to_owned()));
}

#[test]
fn a_web_only_item_in_a_pinned_folder_is_skipped() {
    let f = Fixture::new(FILES);
    f.remote.set_web_only("d/a.txt");
    f.pin("d").unwrap();
    assert_eq!(f.pinned(), ["d", "d/e/b.txt"]);
    assert_eq!(f.remote.read("d/a.txt").unwrap(), "one");
    f.free("d").unwrap();
    assert!(f.pinned().is_empty());
}

#[test]
fn free_of_a_folder_refuses_a_local_file_that_became_web_only() {
    let f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.remote.set_web_only("d/a.txt");
    assert!(matches!(f.free("d"), Err(DriveError::WebOnly)));
    assert_eq!(f.read("d/a.txt"), "one");
    assert!(!f.local("d/e/b.txt").exists());
}

#[test]
fn a_folder_pin_goes_when_a_server_file_takes_its_place() {
    let f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.remote.remove("d/a.txt");
    f.remote.remove("d/e/b.txt");
    f.remote.write("d", "file");
    // The empty local folder is in the file's way.
    let _ = f.drive().sync(&|_| {}).unwrap();
    assert!(f.local("d").is_dir());
    f.free("d").unwrap();
    assert!(f.pinned().is_empty(), "{:?}", f.pinned());
}

#[test]
fn a_folder_pin_goes_when_a_local_file_takes_its_place() {
    let f = Fixture::new(FILES);
    f.pin("d").unwrap();
    fs::remove_dir_all(f.local("d")).unwrap();
    f.write("d", "mine");
    assert!(matches!(f.free("d"), Err(DriveError::Unsynced)));
    assert_eq!(f.read("d"), "mine");
    assert!(f.pinned().is_empty(), "{:?}", f.pinned());
    fs::remove_file(f.local("d")).unwrap();
    f.sync();
    assert!(!f.local("d/a.txt").exists());
}

#[test]
fn a_closed_drive_stops_keeping_a_folder() {
    let f = Arc::new(Fixture::new(FILES));
    let closer = Arc::downgrade(&f);
    f.remote
        .during_next_fetch(move || closer.upgrade().unwrap().drive().close());
    assert!(f.pin("d").is_err());
    assert_eq!(f.remote.fetches(), 1);
    assert!(!f.local("d/e/b.txt").exists());
    // Nor does a call that waited for the drive change anything.
    let stored = f.stored();
    assert!(f.pin("d/e").is_err());
    assert_eq!(f.stored(), stored);
}

#[test]
fn a_closed_drive_frees_nothing_of_a_folder() {
    let f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.drive().close();
    assert!(f.free("d").is_err());
    assert_eq!(f.read("d/a.txt"), "one");
    assert_eq!(f.pinned(), ["d", "d/a.txt", "d/e/b.txt"]);
}

#[test]
fn a_drive_closed_while_freeing_a_folder_keeps_the_rest() {
    let f = Arc::new(Fixture::new(FILES));
    f.pin("d").unwrap();
    let closer = Arc::downgrade(&f);
    f.remote
        .during_next_revision(move || closer.upgrade().unwrap().drive().close());
    assert!(f.free("d").is_err());
    assert!(!f.local("d/a.txt").exists());
    assert_eq!(f.read("d/e/b.txt"), "two");
}

#[test]
fn a_web_only_item_skipped_by_a_folder_pin_is_kept_once_it_has_bytes() {
    for restart in [false, true] {
        let mut f = Fixture::new(FILES);
        f.remote.set_web_only("d/a.txt");
        f.pin("d").unwrap();
        f.sync();
        assert_eq!(f.pinned(), ["d", "d/e/b.txt"]);
        if restart {
            f.restart();
        }
        f.remote.write("d/a.txt", "real");
        f.sync();
        assert_eq!(f.read("d/a.txt"), "real", "restart: {restart}");
        assert_eq!(f.pinned(), ["d", "d/a.txt", "d/e/b.txt"]);
    }
}

#[test]
fn pinning_a_folder_again_also_keeps_a_freed_file_that_is_web_only_now() {
    let f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.free("d/a.txt").unwrap();
    f.remote.set_web_only("d/a.txt");
    f.pin("d").unwrap();
    f.remote.write("d/a.txt", "real");
    f.sync();
    assert_eq!(f.read("d/a.txt"), "real");
    assert_eq!(f.pinned(), ["d", "d/a.txt", "d/e/b.txt"]);
}

#[test]
fn a_drive_closed_while_listing_pins_nothing() {
    let f = Arc::new(Fixture::new(FILES));
    let stored = f.stored();
    let closer = Arc::downgrade(&f);
    f.remote
        .during_next_list(move || closer.upgrade().unwrap().drive().close());
    assert!(f.pin("d").is_err());
    assert!(f.pinned().is_empty());
    assert_eq!(f.stored(), stored);
}

#[test]
fn a_freed_file_stays_freed_after_it_is_opened() {
    let mut f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.free("d/a.txt").unwrap();
    f.drive().open("d/a.txt", &|_| {}).unwrap();
    f.restart();
    f.sync();
    assert_eq!(f.pinned(), ["d", "d/e/b.txt"]);
    // Pinning the folder again keeps it.
    f.pin("d").unwrap();
    assert_eq!(f.pinned(), ["d", "d/a.txt", "d/e/b.txt"]);
}

#[test]
fn a_pin_that_is_not_saved_leaves_a_freed_file_freed() {
    for pinned_again in ["d/a.txt", "d"] {
        let f = Fixture::new(FILES);
        f.pin("d").unwrap();
        f.free("d/a.txt").unwrap();
        f.break_store();
        assert!(f.pin(pinned_again).is_err(), "{pinned_again}");
        assert_eq!(f.pinned(), ["d", "d/e/b.txt"], "{pinned_again}");
        f.mend_store();
        f.sync();
        assert_eq!(f.pinned(), ["d", "d/e/b.txt"], "{pinned_again}");
    }
}

#[test]
fn a_folder_pin_goes_once_the_folder_is_neither_on_the_server_nor_on_disk() {
    let f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.remote.remove("d/a.txt");
    f.remote.remove("d/e/b.txt");
    // Its empty folders are still on disk.
    f.sync();
    assert_eq!(f.pinned(), ["d"]);
    fs::remove_dir_all(f.local("d")).unwrap();
    // Neither a paused sync nor a failed one can tell.
    f.drive().set_paused(true);
    f.sync();
    f.drive().set_paused(false);
    f.remote.set_offline(true);
    assert!(f.drive().sync(&|_| {}).is_err());
    assert_eq!(f.pinned(), ["d"]);
    f.remote.set_offline(false);
    f.sync();
    assert!(f.pinned().is_empty());
}

#[test]
fn a_store_without_folder_pins_loads_and_is_not_set_aside() {
    let mut f = Fixture::new(FILES);
    f.pin("f.txt").unwrap();
    assert!(!f.stored().contains("folder_pins"), "{}", f.stored());
    f.restart();
    assert_eq!(f.pinned(), ["f.txt"]);
    f.sync();
    f.pin("d").unwrap();
    assert!(f.stored().contains("folder_pins"), "{}", f.stored());
    f.free("d").unwrap();
    assert!(!f.stored().contains("folder_pins"), "{}", f.stored());
}

#[test]
fn a_store_with_a_bad_folder_pin_is_set_aside() {
    let mut f = Fixture::new(FILES);
    f.pin("d").unwrap();
    f.drive = None;
    let stored = f
        .stored()
        .replace(r#""folders":["d"]"#, r#""folders":["../d"]"#);
    fs::write(f.dir.path().join("store.json"), stored).unwrap();
    f.start();
    assert!(f.drive().rejected_store().is_some());
    assert!(f.pinned().is_empty());
}
