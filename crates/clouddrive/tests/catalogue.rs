//! The catalogue of a drive, and a drive whose files are in a content folder
//! apart from its public root (G-CLOUDDRIVE-CATALOGUE-CORE): over the mock
//! remote and the WebDAV test server.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use support::webdav::{entry, DavServer, COLLECTION};
use support::MockRemote;
use tuna_clouddrive::drive::{CatalogueEntry, CatalogueKind, Drive, ItemState};

fn drive(remote: Arc<MockRemote>) -> (tempfile::TempDir, Drive) {
    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::new(dir.path(), remote).unwrap();
    drive.refresh(&|_| {}).unwrap();
    (dir, drive)
}

fn item(drive: &Drive, path: &str) -> CatalogueEntry {
    let found = drive.catalogue().into_iter().find(|item| item.path == path);
    found.unwrap_or_else(|| panic!("{path} is not in the catalogue"))
}

fn paths(drive: &Drive) -> Vec<String> {
    drive
        .catalogue()
        .into_iter()
        .map(|item| item.path)
        .collect()
}

#[test]
fn listed_size_and_time_reach_the_catalogue_without_a_download() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("docs/b.txt", "three")]);
    let (dir, drive) = drive(remote.clone());
    assert_eq!(paths(&drive), ["a.txt", "docs", "docs/b.txt"]);
    let file = item(&drive, "docs/b.txt");
    assert_eq!(file.kind, CatalogueKind::File);
    assert_eq!(file.size, Some(5));
    assert_eq!(file.modified, Some(1_700_000_002));
    let folder = item(&drive, "docs");
    assert_eq!(folder.kind, CatalogueKind::Folder);
    assert_eq!((folder.size, folder.modified), (None, None));
    assert_eq!(remote.fetches(), 0);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn an_unknown_size_or_time_stays_unknown() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("empty", "")]);
    remote.omit_metadata("a.txt");
    let (_dir, drive) = drive(remote);
    let unknown = item(&drive, "a.txt");
    assert_eq!((unknown.size, unknown.modified), (None, None));
    // An empty file is not the same as one of unknown size.
    assert_eq!(item(&drive, "empty").size, Some(0));
}

#[test]
fn web_only_items_and_rejected_names_are_left_out() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("page", "")]);
    remote.set_web_only("page");
    remote.list_raw_name("..");
    remote.list_raw_name("x/y");
    let (_dir, drive) = drive(remote);
    assert_eq!(paths(&drive), ["a.txt"]);
}

#[test]
fn inode_numbers_stay_across_listings_and_are_not_reused() {
    let remote = MockRemote::with(&[("a.txt", "one"), ("docs/b.txt", "two")]);
    let (_dir, drive) = drive(remote.clone());
    let number = |path| item(&drive, path).inode;
    let first: Vec<_> = drive.catalogue().iter().map(|item| item.inode).collect();
    let (a, b, docs) = (number("a.txt"), number("docs/b.txt"), number("docs"));
    // 1 is the root's.
    assert!(first.iter().all(|inode| *inode > 1), "{first:?}");

    remote.write("a.txt", "changed");
    drive.refresh(&|_| {}).unwrap();
    assert_eq!((number("a.txt"), number("docs/b.txt")), (a, b));
    assert_eq!(number("docs"), docs);

    remote.remove("a.txt");
    drive.refresh(&|_| {}).unwrap();
    remote.write("a.txt", "again");
    remote.write("c.txt", "new");
    drive.refresh(&|_| {}).unwrap();
    // A file in place of a folder is another thing.
    remote.remove("docs/b.txt");
    remote.write("docs", "a file now");
    drive.refresh(&|_| {}).unwrap();

    let used = first;
    for path in ["a.txt", "c.txt", "docs"] {
        assert!(!used.contains(&number(path)), "{path}");
    }
    assert_ne!(number("a.txt"), number("c.txt"));

    // Nor by another drive of this process.
    let (_other_dir, other) = self::drive(remote.clone());
    let ours: Vec<_> = drive.catalogue().iter().map(|item| item.inode).collect();
    for item in other.catalogue() {
        assert!(!ours.contains(&item.inode) && !used.contains(&item.inode));
    }
}

#[test]
fn a_failed_listing_keeps_the_catalogue() {
    let remote = MockRemote::with(&[("a.txt", "one")]);
    let (_dir, drive) = drive(remote.clone());
    let before = drive.catalogue();
    remote.set_offline(true);
    drive.refresh(&|_| {}).unwrap_err();
    assert_eq!(drive.catalogue(), before);
}

#[test]
fn a_webdav_listing_gives_size_and_time() {
    let dir = tempfile::tempdir().unwrap();
    let server = DavServer::with(&[("a.txt", "one")]);
    let drive = Drive::new(dir.path(), Arc::new(server.engine())).unwrap();
    drive.refresh(&|_| {}).unwrap();
    let file = item(&drive, "a.txt");
    assert_eq!(file.size, Some(3));
    // Tue, 14 Nov 2023 22:13:01 GMT, as the server writes it.
    assert_eq!(file.modified, Some(1_699_999_981));
    assert!(server
        .requests()
        .iter()
        .all(|line| !line.starts_with("GET")));
}

#[test]
fn a_missing_or_malformed_webdav_size_or_time_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let server = DavServer::with(&[]);
    let listed = |name: &str, more: &str| {
        let etag = "<d:resourcetype/><d:getetag>&quot;x&quot;</d:getetag>";
        entry(&format!("{COLLECTION}/{name}"), &format!("{etag}{more}"))
    };
    let size = |size: &str| format!("<d:getcontentlength>{size}</d:getcontentlength>");
    let time = |time: &str| format!("<d:getlastmodified>{time}</d:getlastmodified>");
    let entries = [
        listed("missing", ""),
        listed("words", &(size("big") + &time("yesterday"))),
        listed("signed", &(size("+3") + &time("1700000000"))),
        listed("negative", &size("-1")),
        listed("overflow", &size("99999999999999999999")),
        listed("beyond-off_t", &size("9223372036854775808")),
        listed("blank", &(size("") + &time(""))),
    ];
    server.set_extra_entries(&entries.concat());
    let drive = Drive::new(dir.path(), Arc::new(server.engine())).unwrap();
    drive.refresh(&|_| {}).unwrap();
    assert_eq!(drive.catalogue().len(), entries.len());
    for item in drive.catalogue() {
        assert_eq!((item.size, item.modified), (None, None), "{}", item.path);
    }
}

/// A drive with its public root and its content folder apart.
struct Apart {
    dir: tempfile::TempDir,
    remote: Arc<MockRemote>,
}

impl Apart {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("public")).unwrap();
        fs::create_dir(dir.path().join("content")).unwrap();
        let remote = MockRemote::with(files);
        Self { dir, remote }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn open_with_store(&self, store: &Path) -> std::io::Result<Drive> {
        let (public, content) = (self.path("public"), self.path("content"));
        Drive::with_content_folder(&public, &content, self.remote.clone(), store, "mock")
    }

    fn open(&self) -> Drive {
        self.open_with_store(&self.path("store.json")).unwrap()
    }

    fn names(&self, folder: &str) -> usize {
        fs::read_dir(self.path(folder)).unwrap().count()
    }
}

#[test]
fn a_drive_with_a_content_folder_syncs_the_files_there() {
    let apart = Apart::new(&[("a.txt", "one")]);
    let drive = apart.open();
    assert_eq!(drive.root(), apart.path("public"));
    assert_eq!(drive.content_folder(), apart.path("content"));
    drive.pin("a.txt", &|_| {}).unwrap();
    assert_eq!(fs::read(apart.path("content/a.txt")).unwrap(), b"one");
    fs::write(apart.path("content/new.txt"), "saved").unwrap();
    assert!(drive.sync(&|_| {}).unwrap().failed.is_empty());
    assert_eq!(apart.remote.read("new.txt").unwrap(), "saved");
    assert_eq!(drive.state("new.txt").unwrap(), ItemState::Synced);
    assert_eq!(drive.unsynced_files(), Some(0));
    assert_eq!(apart.names("public"), 0);
}

#[test]
fn the_store_names_the_public_root() {
    let apart = Apart::new(&[("a.txt", "one")]);
    apart.open().pin("a.txt", &|_| {}).unwrap();
    let stored = fs::read_to_string(apart.path("store.json")).unwrap();
    let public = apart.path("public");
    assert!(stored.contains(&format!("\"root\":\"{}\"", public.display())));
    // So the folder used as before has the same records.
    fs::remove_dir(&public).unwrap();
    fs::rename(apart.path("content"), &public).unwrap();
    let store = apart.path("store.json");
    let drive = Drive::with_store(&public, apart.remote.clone(), &store, "mock").unwrap();
    assert_eq!(drive.rejected_store(), None);
    assert_eq!(drive.state("a.txt").unwrap(), ItemState::Syncing);
    assert!(drive.sync(&|_| {}).unwrap().failed.is_empty());
    assert_eq!(drive.state("a.txt").unwrap(), ItemState::Synced);
}

#[test]
fn a_content_folder_with_files_and_no_store_holds_them() {
    let apart = Apart::new(&[]);
    fs::write(apart.path("content/a.txt"), "whose?").unwrap();
    let drive = apart.open();
    assert!(drive.local_files_held());
    assert_eq!(drive.sync(&|_| {}).unwrap().held, ["a.txt"]);
    assert_eq!(apart.remote.paths(), [""; 0]);
}

#[test]
fn a_replaced_content_folder_loses_no_file() {
    let apart = Apart::new(&[("a.txt", "one")]);
    let drive = apart.open();
    drive.pin("a.txt", &|_| {}).unwrap();
    fs::write(apart.path("content/new.txt"), "unsynced").unwrap();
    fs::rename(apart.path("content"), apart.path("moved")).unwrap();
    fs::create_dir(apart.path("content")).unwrap();
    fs::write(apart.path("content/a.txt"), "another").unwrap();

    // It cannot be told what is unsynced, so nothing may be removed.
    assert_eq!(drive.unsynced_files(), None);
    drive.sync(&|_| {}).unwrap();
    assert_eq!(fs::read(apart.path("content/a.txt")).unwrap(), b"another");
    assert_eq!(apart.names("content"), 1);
    assert_eq!(fs::read(apart.path("moved/a.txt")).unwrap(), b"one");
    assert_eq!(fs::read(apart.path("moved/new.txt")).unwrap(), b"unsynced");
    assert_eq!(apart.remote.read("a.txt").unwrap(), "one");
}

#[test]
fn a_store_inside_the_content_folder_is_refused() {
    let apart = Apart::new(&[]);
    for folder in ["content", "public"] {
        let store = apart.path(folder).join("store.json");
        assert!(apart.open_with_store(&store).is_err(), "{folder}");
        assert!(!store.exists());
    }
}
