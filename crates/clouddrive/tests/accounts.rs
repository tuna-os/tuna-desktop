//! Drives for the accounts of a stand-in for GNOME Online Accounts, on a
//! private bus.

mod support;

use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::PathBuf;

use support::bus::{connect, Bus};
use support::goa::{self, Account, Goa};
use support::webdav::{DavServer, PASSWORD, USER};
use tuna_clouddrive::accounts::{self, Accounts, Error, Reason};
use tuna_clouddrive::engine::Version;
use zbus::Connection;

/// A home and a state folder, and a bus. Each [`open`](Self::open) is one start
/// of the service.
struct Machine {
    client: Connection,
    home: PathBuf,
    state: PathBuf,
    bus: Bus,
    _dir: tempfile::TempDir,
}

/// What a start gave, and the `GetPassword` calls it made.
struct Start {
    accounts: Accounts,
    asked: Vec<(String, String)>,
}

impl Start {
    /// Drive name and root folder name.
    fn folders(&self) -> Vec<(&str, &str)> {
        let folders = self.accounts.folders.iter();
        folders
            .map(|folder| {
                let root = folder.drive().root().file_name().unwrap();
                (folder.name(), root.to_str().unwrap())
            })
            .collect()
    }

    /// The end of the object path and the reason.
    fn skipped(&self) -> Vec<(&str, Reason)> {
        let skipped = self.accounts.skipped.iter();
        skipped
            .map(|skipped| {
                let path = skipped.account.as_str();
                (path.rsplit('/').next().unwrap(), skipped.reason)
            })
            .collect()
    }

    /// Syncs every drive once.
    fn sync(&self) {
        for folder in &self.accounts.folders {
            let report = folder.drive().sync(&|_| {}).unwrap();
            assert!(report.failed.is_empty(), "{:?}", report.failed);
            assert!(report.held.is_empty(), "{:?}", report.held);
        }
    }
}

impl Machine {
    fn new() -> Self {
        let bus = Bus::start();
        let dir = tempfile::tempdir().unwrap();
        let (home, state) = (dir.path().join("home"), dir.path().join("state"));
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&state).unwrap();
        Self {
            client: zbus::block_on(connect(&bus.address).build()).unwrap(),
            home,
            state,
            bus,
            _dir: dir,
        }
    }

    fn try_open(&self) -> Result<Accounts, Error> {
        zbus::block_on(accounts::open(&self.client, &self.home, &self.state))
    }

    fn open(&self, accounts: &[Account]) -> Start {
        let goa = Goa::start(&self.bus.address, accounts);
        let accounts = self.try_open().unwrap();
        Start {
            accounts,
            asked: goa.asked(),
        }
    }

    fn home_names(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&self.home)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// `account` is skipped for `reason` without asking for its password, and
    /// leaves nothing behind.
    fn refuses(&self, account: Account, reason: Reason) {
        let start = self.open(std::slice::from_ref(&account));
        assert_eq!(start.skipped(), [(account.object.as_str(), reason)]);
        assert_eq!(start.folders(), []);
        assert_eq!(start.asked, []);
        assert!(self.home_names().is_empty());
        assert_eq!(std::fs::read_dir(&self.state).unwrap().count(), 0);
    }
}

fn asked(ids: &[&str]) -> Vec<(String, String)> {
    let call = |id: &&str| ((*id).to_owned(), "password".to_owned());
    ids.iter().map(call).collect()
}

#[test]
fn without_online_accounts_there_are_no_drives() {
    let machine = Machine::new();
    let opened = machine.try_open().unwrap();
    assert!(opened.folders.is_empty() && opened.skipped.is_empty());
}

#[test]
fn accounts_that_are_no_enabled_nextcloud_are_not_reported() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let account = |id| Account::nextcloud(id, &server);
    let start = machine.open(&[
        Account {
            provider: "webdav".to_owned(),
            ..account("a")
        },
        Account {
            files: false,
            ..account("b")
        },
        Account {
            files_disabled: true,
            ..account("c")
        },
    ]);
    assert_eq!(start.skipped(), []);
    assert_eq!(start.folders(), []);
    assert_eq!(start.asked, []);
    assert!(machine.home_names().is_empty());
}

#[test]
fn an_account_that_cannot_be_used_safely_is_skipped_without_its_password() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let account = || Account::nextcloud("a", &server);
    machine.refuses(
        Account {
            accept_ssl_errors: true,
            ..account()
        },
        Reason::AcceptsAnyCertificate,
    );
    machine.refuses(
        Account {
            attention_needed: true,
            ..account()
        },
        Reason::NeedsAttention,
    );
    let uri = |uri: &str| Account {
        uri: uri.to_owned(),
        ..account()
    };
    for address in [
        "dav://alice@cloud.example/remote.php/webdav",
        "dav://alice@localhost/remote.php/webdav",
        "davs://alice:secret@cloud.example/remote.php/webdav",
        "https://alice@cloud.example/remote.php/webdav",
        "smb://alice@cloud.example/share",
        "davs://alice@cloud.example/?query",
        "cloud.example",
        "davs://",
        "",
    ] {
        machine.refuses(uri(address), Reason::InvalidAddress);
    }
    let identity = "alice:x".to_owned();
    machine.refuses(
        Account {
            identity,
            ..account()
        },
        Reason::InvalidAddress,
    );
    let long = "a".repeat(129);
    for id in ["", "../a", "a/b", "a.b", "a b", "é", &long] {
        machine.refuses(
            Account {
                id: id.to_owned(),
                ..account()
            },
            Reason::InvalidId,
        );
    }
}

#[test]
fn an_account_over_https_opens_without_contacting_its_server() {
    let machine = Machine::new();
    let account = Account {
        id: "a".repeat(128),
        identity: "alice@example.org".to_owned(),
        uri: "davs://alice%40example.org@cloud.invalid/remote.php/webdav".to_owned(),
        ..Account::nextcloud("a", &DavServer::with(&[]))
    };
    let start = machine.open(&[account]);
    assert_eq!(start.skipped(), []);
    assert_eq!(start.folders(), [("Nextcloud", "Nextcloud")]);
}

#[test]
fn an_online_accounts_drive_lists_the_versions_of_a_file() {
    let machine = Machine::new();
    let server = DavServer::with(&[("a.txt", "current")]);
    server.set_file_id("4711");
    let date = "Sun, 06 Nov 1994 08:49:37 GMT";
    server.set_versions("a.txt", &[("784111777", date, 3)]);
    let account = Account::nextcloud("a", &server);
    assert!(account.uri.starts_with("dav://"), "{}", account.uri);
    assert!(account.uri.ends_with("/remote.php/webdav"));

    let start = machine.open(&[account]);
    let versions = start.accounts.folders[0].drive().versions("a.txt").unwrap();
    let expected = Version {
        id: "784111777".to_owned(),
        modified: 784_111_777,
        size: 3,
    };
    assert_eq!(versions, [expected]);
}

#[test]
fn two_objects_with_one_account_id_do_not_share_a_folder() {
    let machine = Machine::new();
    let first = Account::nextcloud("a", &DavServer::with(&[]));
    let second = Account {
        object: "b".to_owned(),
        ..first.clone()
    };
    let start = machine.open(&[first, second]);
    assert_eq!(start.folders(), [("Nextcloud", "Nextcloud")]);
    assert_eq!(start.skipped(), [("b", Reason::InvalidId)]);
}

#[test]
fn an_existing_folder_is_never_adopted() {
    let machine = Machine::new();
    // Even an empty folder, or a link to nothing.
    std::fs::create_dir(machine.home.join("Nextcloud")).unwrap();
    symlink("nowhere", machine.home.join("Nextcloud 2")).unwrap();
    let server = DavServer::with(&[("a.txt", "one")]);
    let start = machine.open(&[Account::nextcloud("a", &server)]);
    assert_eq!(start.folders(), [("Nextcloud 3", "Nextcloud 3")]);
    std::fs::write(machine.home.join("Nextcloud/mine.txt"), "mine").unwrap();
    start.sync();
    assert_eq!(server.paths(), ["a.txt"]);
    assert!(!machine.home.join("nowhere").exists());
}

#[test]
fn two_accounts_keep_their_folders_when_their_order_changes() {
    let machine = Machine::new();
    let servers = [DavServer::with(&[]), DavServer::with(&[])];
    let mut one = Account::nextcloud("one", &servers[0]);
    let mut two = Account::nextcloud("two", &servers[1]);
    let start = machine.open(&[one.clone(), two.clone()]);
    let folders = [("Nextcloud", "Nextcloud"), ("Nextcloud 2", "Nextcloud 2")];
    assert_eq!(start.folders(), folders);
    assert_eq!(start.asked, asked(&["one", "two"]));
    drop(start);

    std::fs::write(machine.home.join("Nextcloud/1.txt"), "1").unwrap();
    std::fs::write(machine.home.join("Nextcloud 2/2.txt"), "2").unwrap();
    std::mem::swap(&mut one.object, &mut two.object);
    let start = machine.open(&[one, two]);
    assert_eq!(start.asked, asked(&["two", "one"]));
    assert_eq!(start.folders(), [folders[1], folders[0]]);
    start.sync();
    assert_eq!(servers[0].paths(), ["1.txt"]);
    assert_eq!(servers[1].paths(), ["2.txt"]);
}

#[test]
fn a_missing_or_replaced_folder_is_neither_recreated_nor_followed() {
    let machine = Machine::new();
    let server = DavServer::with(&[("a.txt", "one")]);
    let account = Account::nextcloud("a", &server);
    machine.open(std::slice::from_ref(&account));
    let folder = machine.home.join("Nextcloud");
    let skipped = |machine: &Machine| {
        let start = machine.open(std::slice::from_ref(&account));
        assert_eq!(start.skipped(), [("a", Reason::FolderMissing)]);
        assert_eq!(start.folders(), []);
        assert_eq!(start.asked, []);
    };
    std::fs::rename(&folder, machine.home.join("moved")).unwrap();
    skipped(&machine);
    assert_eq!(machine.home_names(), ["moved"]);
    symlink("moved", &folder).unwrap();
    skipped(&machine);
    std::fs::remove_file(&folder).unwrap();
    std::fs::write(&folder, "a file").unwrap();
    skipped(&machine);
    std::fs::remove_file(&folder).unwrap();

    // Another account does not get the name: the folder may come back.
    let other = Account::nextcloud("b", &server);
    let start = machine.open(&[account.clone(), other]);
    assert_eq!(start.folders(), [("Nextcloud 2", "Nextcloud 2")]);
    drop(start);

    std::fs::rename(machine.home.join("moved"), &folder).unwrap();
    let start = machine.open(&[account]);
    assert_eq!(start.folders(), [("Nextcloud", "Nextcloud")]);
}

#[test]
fn a_damaged_names_file_opens_no_drive_and_is_kept() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let accounts = ["a", "b"].map(|id| Account::nextcloud(id, &server));
    machine.open(&accounts[..1]);
    let file = machine.state.join("folders.json");
    let good = std::fs::read_to_string(&file).unwrap();
    assert_eq!(good, r#"{"version":1,"folders":{"a":"Nextcloud"}}"#);
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let _goa = Goa::start(&machine.bus.address, &accounts);
    for damaged in [
        String::new(),
        good[1..].to_owned(),
        good.replace(":1", ":2"),
        good.replace("\"version\":1", "\"version\":1,\"more\":1"),
        good.replace("\"a\"", "\"../a\""),
        good.replace("Nextcloud", ""),
        good.replace("Nextcloud", "."),
        good.replace("Nextcloud", ".."),
        good.replace("Nextcloud", "/etc"),
        good.replace("Nextcloud", "a/b"),
        good.replace("Nextcloud", "a\\u0000"),
        // Two accounts must not share a folder.
        good.replace("\"a\"", "\"b\":\"Nextcloud\",\"a\""),
    ] {
        std::fs::write(&file, &damaged).unwrap();
        let error = machine.try_open().expect_err(&damaged);
        assert!(matches!(error, Error::DamagedNames), "{damaged}: {error:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), damaged);
        assert_eq!(machine.home_names(), ["Nextcloud"]);
    }
    std::fs::write(&file, &good).unwrap();
    assert_eq!(machine.try_open().unwrap().folders.len(), 2);
}

#[test]
fn a_folder_whose_name_cannot_be_remembered_is_not_left_behind() {
    let machine = Machine::new();
    let account = Account::nextcloud("a", &DavServer::with(&[]));
    std::fs::remove_dir(&machine.state).unwrap();
    let start = machine.open(std::slice::from_ref(&account));
    assert_eq!(start.skipped(), [("a", Reason::Local)]);
    assert!(machine.home_names().is_empty());
    std::fs::create_dir(&machine.state).unwrap();
    assert_eq!(machine.open(&[account]).folders().len(), 1);
}

#[test]
fn a_failing_password_leaves_no_folder_and_does_not_stop_another_account() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let failing = Account {
        password: None,
        ..Account::nextcloud("a", &server)
    };
    let start = machine.open(&[failing, Account::nextcloud("b", &server)]);
    assert_eq!(start.skipped(), [("a", Reason::NoPassword)]);
    assert_eq!(start.folders(), [("Nextcloud", "Nextcloud")]);
    assert_eq!(start.asked, asked(&["a", "b"]));
    assert_eq!(machine.home_names(), ["Nextcloud"]);
}

#[test]
fn no_error_or_reason_names_the_account() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let account = |id| Account::nextcloud(id, &server);
    let failing = Account {
        password: None,
        ..account("a")
    };
    let refused = Account {
        uri: format!("dav://{USER}:{PASSWORD}@cloud.example/"),
        ..account("b")
    };
    let start = machine.open(&[failing, refused, account("c")]);
    assert_eq!(start.accounts.skipped.len(), 2);
    let mut texts = vec![format!("{:?}", start.accounts)];
    for skipped in &start.accounts.skipped {
        texts.push(format!("{skipped:?} {}", skipped.reason));
    }
    drop(start);

    // The password is not stored either.
    for entry in std::fs::read_dir(&machine.state).unwrap() {
        let stored = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!stored.contains(PASSWORD));
    }

    std::fs::write(machine.state.join("folders.json"), "{").unwrap();
    let goa = Goa::start(&machine.bus.address, &[account("a")]);
    let damaged = machine.try_open().unwrap_err();
    std::fs::remove_dir_all(&machine.home).unwrap();
    let local = machine.try_open().unwrap_err();
    assert!(matches!(local, Error::Local(_)));
    drop(goa);
    let _goa = goa::broken(&machine.bus.address);
    let broken = machine.try_open().unwrap_err();
    assert!(matches!(broken, Error::OnlineAccounts));
    for error in [damaged, local, broken] {
        texts.push(format!("{error:?} {error}"));
    }
    for text in texts {
        for private in [PASSWORD, USER, "cloud.example", "127.0.0.1", goa::FAILURE] {
            assert!(!text.contains(private), "{text}");
        }
    }
}

/// Account `a` with a folder that a service with placeholders would have
/// recorded as mounted: an empty mount point, and a content folder with a file.
/// Returns the data folder and `folders.json` as written.
fn mounted_folder(machine: &Machine, layout: &str) -> (PathBuf, String) {
    let data = machine.home.with_file_name("data");
    let content = data.join("a/files");
    std::fs::create_dir_all(&content).unwrap();
    std::fs::write(content.join("kept.txt"), "kept").unwrap();
    let inode = content.metadata().unwrap().ino();
    let root = machine.home.join("Nextcloud");
    std::fs::create_dir(&root).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500)).unwrap();
    let names = format!(
        r#"{{"version":2,"folders":{{"a":"Nextcloud"}},"layouts":{{"a":{{"layout":"{layout}","inode":{inode}}}}}}}"#
    );
    std::fs::write(machine.state.join("folders.json"), &names).unwrap();
    (data, names)
}

/// Account `a` with a folder that a service with placeholders stopped entering
/// after `step`: `recorded` (nothing moved yet), `renamed` (the folder is the
/// content folder, and there is no mount point) or `made` (an empty mount
/// point too). Returns the data folder and the inode of the folder with the
/// files, which has `kept.txt`.
fn entering_folder(machine: &Machine, step: &str) -> (PathBuf, u64) {
    let data = machine.home.with_file_name("data");
    let (root, content) = (machine.home.join("Nextcloud"), data.join("a/files"));
    std::fs::create_dir_all(data.join("a")).unwrap();
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("kept.txt"), "kept").unwrap();
    let inode = root.metadata().unwrap().ino();
    let names = format!(
        r#"{{"version":2,"folders":{{"a":"Nextcloud"}},"layouts":{{"a":{{"layout":"entering","inode":{inode}}}}}}}"#
    );
    std::fs::write(machine.state.join("folders.json"), names).unwrap();
    if step != "recorded" {
        std::fs::rename(&root, &content).unwrap();
    }
    if step == "made" {
        std::fs::create_dir(&root).unwrap();
    }
    (data, inode)
}

impl Machine {
    fn stored_names(&self) -> String {
        std::fs::read_to_string(self.state.join("folders.json")).unwrap()
    }

    fn open_with_placeholders(&self, accounts: &[Account], data: &std::path::Path) -> Start {
        let goa = Goa::start(&self.bus.address, accounts);
        let accounts = zbus::block_on(accounts::open_with_placeholders(
            &self.client,
            &self.home,
            &self.state,
            data,
        ))
        .unwrap();
        Start {
            accounts,
            asked: goa.asked(),
        }
    }

    /// What a start without the option does first.
    fn leave_placeholders(&self, data: &std::path::Path) {
        accounts::leave_placeholders(&self.home, &self.state, data);
    }
}

/// What `folders.json` says of an account whose folder is a real one.
const REAL_FOLDER: &str = r#"{"version":1,"folders":{"a":"Nextcloud"}}"#;

#[test]
fn a_mounted_folder_without_the_option_becomes_a_real_one() {
    let machine = Machine::new();
    let server = DavServer::with(&[("remote.txt", "remote")]);
    let (data, _names) = mounted_folder(&machine, "mounted");
    let content = data.join("a/files");
    let files = [
        ("kept.txt", "kept"),
        ("folder/unsynced.txt", "unsynced"),
        (".goutputstream-ABC123", "temporary"),
        (".xdp-kept.txt-ABC123", "portal"),
    ];
    std::fs::create_dir(content.join("folder")).unwrap();
    for (name, text) in files {
        std::fs::write(content.join(name), text).unwrap();
    }
    let inode = content.metadata().unwrap().ino();

    machine.leave_placeholders(&data);
    let root = machine.home.join("Nextcloud");
    assert_eq!(root.metadata().unwrap().ino(), inode, "moved, not copied");
    for (name, text) in files {
        assert_eq!(std::fs::read_to_string(root.join(name)).unwrap(), text);
    }
    assert!(!content.exists());
    assert_eq!(machine.stored_names(), REAL_FOLDER);

    let start = machine.open(&[Account::nextcloud("a", &server)]);
    assert_eq!(start.folders(), [("Nextcloud", "Nextcloud")]);
    assert_eq!(start.skipped(), []);
    let drive = start.accounts.folders[0].drive();
    assert_eq!(drive.content_folder(), drive.root());
    assert_eq!(server.requests(), [""; 0]);
    assert_eq!(server.paths(), ["remote.txt"]);
}

#[test]
fn a_crash_at_each_step_of_a_move_loses_nothing() {
    let server = DavServer::with(&[]);
    // Leaving or entering, stopped before or after each of its steps. Entering
    // that stopped after the mount is a dead mount that a start detaches
    // first, then it is as `made` (`a_dead_mount_is_replaced`).
    let steps = [
        ("leaving", "not begun"),
        ("leaving", "recorded"),
        ("leaving", "removed"),
        ("leaving", "renamed"),
        ("entering", "recorded"),
        ("entering", "renamed"),
        ("entering", "made"),
    ];
    for ((layout, step), option) in steps
        .iter()
        .flat_map(|step| [(*step, false), (*step, true)])
    {
        // Not begun, the folder is still mounted, which the option keeps.
        if option && step == "not begun" {
            continue;
        }
        let case = format!("{layout} {step}, option {option}");
        let machine = Machine::new();
        let root = machine.home.join("Nextcloud");
        let (data, inode) = if layout == "entering" {
            entering_folder(&machine, step)
        } else {
            let recorded = if step == "not begun" {
                "mounted"
            } else {
                "leaving"
            };
            let (data, _names) = mounted_folder(&machine, recorded);
            let content = data.join("a/files");
            let inode = content.metadata().unwrap().ino();
            if matches!(step, "removed" | "renamed") {
                std::fs::remove_dir(&root).unwrap();
            }
            if step == "renamed" {
                std::fs::rename(&content, &root).unwrap();
            }
            (data, inode)
        };
        let content = data.join("a/files");
        let account = [Account::nextcloud("a", &server)];
        // The option is tried without an account: one that could be mounted
        // would be entered again, which only some machines can.
        if option {
            drop(machine.open_with_placeholders(&[], &data));
        } else {
            machine.leave_placeholders(&data);
        }
        let start = machine.open(&account);
        assert_eq!(start.folders(), [("Nextcloud", "Nextcloud")], "{case}");
        let drive = start.accounts.folders[0].drive();
        assert_eq!(drive.content_folder(), drive.root(), "{case}");
        let kept = std::fs::read_to_string(root.join("kept.txt")).unwrap();
        assert_eq!(kept, "kept", "{case}");
        assert_eq!(root.metadata().unwrap().ino(), inode, "{case}: moved");
        assert!(!content.exists(), "{case}");
        assert_eq!(machine.stored_names(), REAL_FOLDER, "{case}");
    }
    assert_eq!(server.requests(), [""; 0]);
}

#[test]
fn files_in_the_mount_point_stop_the_move() {
    let server = DavServer::with(&[]);
    let cases = [
        ("mounted", false),
        ("leaving", false),
        ("leaving", true),
        ("entering", false),
        ("entering", true),
    ];
    for (layout, option) in cases {
        let case = format!("{layout}, option {option}");
        let machine = Machine::new();
        let (data, names) = mounted_folder(&machine, layout);
        let root = machine.home.join("Nextcloud");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(root.join("new.txt"), "new").unwrap();
        let account = [Account::nextcloud("a", &server)];
        let start = if option {
            machine.open_with_placeholders(&account, &data)
        } else {
            machine.leave_placeholders(&data);
            machine.open(&account)
        };
        assert_eq!(start.folders(), [], "{case}");
        assert_eq!(start.skipped(), [("a", Reason::NotMounted)], "{case}");
        assert_eq!(start.asked, [], "{case}");
        assert_eq!(machine.stored_names(), names, "{case}");
        let kept = std::fs::read_to_string(data.join("a/files/kept.txt")).unwrap();
        assert_eq!(kept, "kept", "{case}");
        let new = std::fs::read_to_string(root.join("new.txt")).unwrap();
        assert_eq!(new, "new", "{case}");
    }
}

#[test]
fn a_mounted_folder_that_is_not_as_recorded_opens_no_drive() {
    let server = DavServer::with(&[]);
    let spoils = [
        "mount point",
        "no mount point",
        "a link as mount point",
        "content folder",
    ];
    for (spoil, option) in spoils.iter().flat_map(|s| [(*s, false), (*s, true)]) {
        let case = format!("{spoil}, option {option}");
        let machine = Machine::new();
        let (data, names) = mounted_folder(&machine, "mounted");
        let root = machine.home.join("Nextcloud");
        match spoil {
            "mount point" => {
                std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
                std::fs::write(root.join("new.txt"), "new").unwrap();
            }
            "no mount point" => std::fs::remove_dir(&root).unwrap(),
            "a link as mount point" => {
                std::fs::remove_dir(&root).unwrap();
                symlink("nowhere", &root).unwrap();
            }
            _ => {
                std::fs::rename(data.join("a/files"), data.join("a/elsewhere")).unwrap();
                std::fs::create_dir(data.join("a/files")).unwrap();
            }
        }
        let account = [Account::nextcloud("a", &server)];
        let start = if option {
            machine.open_with_placeholders(&account, &data)
        } else {
            machine.leave_placeholders(&data);
            machine.open(&account)
        };
        assert_eq!(start.folders(), [], "{case}");
        assert_eq!(start.skipped(), [("a", Reason::NotMounted)], "{case}");
        assert_eq!(machine.stored_names(), names, "{case}");
        assert_eq!(std::fs::read_dir(&machine.state).unwrap().count(), 1);
    }
}

#[test]
fn a_layout_that_is_not_handled_is_refused() {
    let server = DavServer::with(&[]);
    let machine = Machine::new();
    let (_data, names) = mounted_folder(&machine, "other");
    let _goa = Goa::start(&machine.bus.address, &[Account::nextcloud("a", &server)]);
    let error = machine.try_open().unwrap_err();
    assert!(matches!(error, Error::DamagedNames));
    assert_eq!(machine.stored_names(), names);
}

#[test]
fn the_default_writes_the_folder_names_as_before() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let start = machine.open(&[Account::nextcloud("a", &server)]);
    assert_eq!(start.folders(), [("Nextcloud", "Nextcloud")]);
    assert_eq!(
        machine.stored_names(),
        r#"{"version":1,"folders":{"a":"Nextcloud"}}"#
    );
}

#[test]
fn an_existing_folder_is_not_mounted_under_the_option() {
    let server = DavServer::with(&[]);
    let spoils = ["a content folder is there", "the data folder is a file"];
    for spoil in spoils {
        let machine = Machine::new();
        let account = Account::nextcloud("a", &server);
        drop(machine.open(std::slice::from_ref(&account)));
        let names = machine.stored_names();
        let root = machine.home.join("Nextcloud");
        std::fs::write(root.join("kept.txt"), "kept").unwrap();
        let inode = root.metadata().unwrap().ino();
        let data = machine.home.with_file_name("data");
        if spoil == "a content folder is there" {
            std::fs::create_dir_all(data.join("a/files")).unwrap();
            std::fs::write(data.join("a/files/other.txt"), "other").unwrap();
        } else {
            std::fs::write(&data, "").unwrap();
        }
        let start = machine.open_with_placeholders(&[account], &data);
        assert_eq!(start.folders(), [("Nextcloud", "Nextcloud")], "{spoil}");
        let drive = start.accounts.folders[0].drive();
        assert_eq!(drive.content_folder(), drive.root(), "{spoil}");
        assert_eq!(machine.stored_names(), names, "{spoil}");
        assert_eq!(root.metadata().unwrap().ino(), inode, "{spoil}");
        let kept = std::fs::read_to_string(root.join("kept.txt")).unwrap();
        assert_eq!(kept, "kept", "{spoil}");
        if spoil == "a content folder is there" {
            let other = std::fs::read_to_string(data.join("a/files/other.txt"));
            assert_eq!(other.unwrap(), "other", "{spoil}");
        }
    }
}

#[test]
fn a_new_folder_without_a_content_folder_stays_a_real_one() {
    let machine = Machine::new();
    let server = DavServer::with(&[]);
    let data = machine.home.with_file_name("data");
    std::fs::write(&data, "").unwrap();
    let start = machine.open_with_placeholders(&[Account::nextcloud("a", &server)], &data);
    assert_eq!(start.folders(), [("Nextcloud", "Nextcloud")]);
    let drive = start.accounts.folders[0].drive();
    assert_eq!(drive.content_folder(), drive.root());
    assert_eq!(
        machine.stored_names(),
        r#"{"version":1,"folders":{"a":"Nextcloud"}}"#
    );
}
