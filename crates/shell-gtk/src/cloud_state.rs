//! What the Cloud Drives toggle does without a toolkit (cloud_drives.rs):
//! it follows the cloud drive service on the session bus
//! (`org.tuna.CloudDrive1`, docs/adr/0020-cloud-drive-service.md), says
//! what the tile and its menu show, pauses and resumes, and posts the
//! notifications for conflicts and errors. The shell draws the tile
//! ([`Ui`]). The rules for held files and for the folder of an account that
//! is gone are here too; a shell that asks about them does so itself.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use gio::prelude::*;
use tuna_shell_host::notifications::Urgency;

use crate::bus_names::watch_name;
use crate::notify::NotifyUi;
use crate::NAME;

pub const BUS_NAME: &str = "org.tuna.CloudDrive";
pub const OBJECT_PATH: &str = "/org/tuna/CloudDrive";
pub const IFACE: &str = "org.tuna.CloudDrive1";
/// Bound on every D-Bus round trip (ms), as in `services`.
const CALL_TIMEOUT_MS: i32 = 2000;
/// Showing files may first start the file manager.
const FILE_MANAGER_TIMEOUT_MS: i32 = 10_000;

pub const TITLE: &str = "Cloud Drives";
/// Adwaita has no cloud icon; this is its folder on a network.
pub const ICON: &str = "folder-remote-symbolic";

const PAUSED: &str = "paused";
const UP_TO_DATE: &str = "up-to-date";
const ERROR: &str = "error";

const SHOW_CONFLICT: &str = "show-conflict";

/// Errors that say the list the user saw is not the one there is now.
pub const HELD_CHANGED: &str = "org.tuna.CloudDrive.Error.HeldChanged";
pub const UNSYNCED_CHANGED: &str = "org.tuna.CloudDrive.Error.UnsyncedChanged";

/// One drive from `ListFolders`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    pub root: PathBuf,
}

/// `GetStatus` and `StatusChanged`: the state, and the number of files
/// syncing or waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: String,
    pub files: u32,
}

/// What the service last said. Empty while nothing owns its name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Service {
    pub folders: Vec<Folder>,
    pub status: Option<Status>,
    /// `GetPauseReason` and `PauseReasonChanged`; empty until told. It only
    /// counts while the state is paused.
    pub pause_reason: String,
    /// `ListHeld` of the listed drives that hold files, by root, as sent.
    pub held: BTreeMap<PathBuf, Vec<String>>,
}

/// What the tile shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub visible: bool,
    pub checked: bool,
    pub subtitle: Option<String>,
}

/// The drives in a `ListFolders` reply. One whose root is not an absolute
/// path is left out.
fn folders(listed: Vec<(String, String)>) -> Vec<Folder> {
    listed
        .into_iter()
        .map(|(name, root)| Folder {
            name,
            root: root.into(),
        })
        .filter(|folder| folder.root.is_absolute())
        .collect()
}

impl Status {
    fn paused(&self) -> bool {
        self.state == PAUSED
    }

    /// The tile's subtitle; none for a state this shell does not know. Of
    /// the reasons for a pause, it names the automatic ones it knows, in
    /// words short enough for the tile: unchecked, it already says paused.
    fn subtitle(&self, pause_reason: &str) -> Option<String> {
        let text = match (self.state.as_str(), self.files) {
            (UP_TO_DATE, _) => "Up to date",
            ("syncing", 1) => "Syncing 1 file",
            ("syncing", files) => return Some(format!("Syncing {files} files")),
            (PAUSED, _) => match pause_reason {
                "metered" => "Metered",
                "power-saver" => "Power saver",
                _ => "Paused",
            },
            ("offline", _) => "Offline",
            (ERROR, _) => "Sync error",
            _ => return None,
        };
        Some(text.to_owned())
    }
}

impl Service {
    pub fn view(&self) -> View {
        match &self.status {
            Some(status) if !self.folders.is_empty() => View {
                visible: true,
                checked: !status.paused(),
                subtitle: status.subtitle(&self.pause_reason),
            },
            _ => View::default(),
        }
    }

    /// The listed drives that hold files. One with a path that is not below
    /// its root is left out: its list could not be shown as it is sent.
    pub fn reviews(&self) -> Vec<Review> {
        self.folders
            .iter()
            .filter_map(|folder| {
                let paths = self.held.get(&folder.root)?;
                let below = |path: &String| below(&folder.root, Path::new(path));
                (!paths.is_empty() && paths.iter().all(below)).then(|| Review {
                    name: folder.name.clone(),
                    root: folder.root.clone(),
                    paths: paths.clone(),
                })
            })
            .collect()
    }

    /// What a click sends with `SetPaused`; nothing before the status is
    /// known.
    fn click_sends(&self) -> Option<bool> {
        self.status.as_ref().map(|status| !status.paused())
    }

    /// The menu's item for the same action.
    pub fn pause_label(&self) -> &'static str {
        if self.click_sends() == Some(false) {
            "Resume Syncing"
        } else {
            "Pause Syncing"
        }
    }
}

/// The held files of one listed drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub name: String,
    pub root: PathBuf,
    /// As `ListHeld` sent them.
    pub paths: Vec<String>,
}

impl Review {
    /// What `AcceptLocalFiles` gets: the root and exactly the listed paths.
    pub fn accept_args(&self) -> (String, Vec<String>) {
        // The root came as a string, so nothing is lost.
        (self.root.to_string_lossy().into_owned(), self.paths.clone())
    }
}

pub fn review_label(name: &str, files: usize) -> String {
    let noun = if files == 1 { "File" } else { "Files" };
    format!("Review {files} Held {noun} in {name}")
}

/// What tells that files are held in a drive: a title and a body.
pub fn held_notice(review: &Review) -> (String, String) {
    match review.paths.len() {
        1 => (
            format!("A File in {} Is Held", review.name),
            "Review it before it is uploaded.".to_owned(),
        ),
        files => (
            format!("{files} Files in {} Are Held", review.name),
            "Review them before they are uploaded.".to_owned(),
        ),
    }
}

/// What tells that the service did not take the held files of the drive
/// `name`; `changed` after [`HELD_CHANGED`].
pub fn not_uploaded(name: &str, changed: bool) -> (&'static str, String) {
    let body = if changed {
        format!("The list of held files in {name} changed.")
    } else {
        format!("The held files in {name} could not be accepted.")
    };
    ("Held Files Were Not Uploaded", body)
}

/// A question about a folder, with a safe answer and one that acts. All of
/// it is plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    pub texts: Vec<String>,
    /// The files it is about, with the list's accessible name.
    pub list: Option<(&'static str, Vec<String>)>,
    pub safe: &'static str,
    pub act: &'static str,
    pub destructive: bool,
}

/// Asks whether to upload a drive's held files.
pub fn held_question(review: &Review) -> Question {
    Question {
        title: format!("Upload Held Files to {}?", review.name),
        texts: vec![
            "These files were in the folder before the service could tell whose they were, \
             so uploading sends them to this account."
                .to_owned(),
            "A file that differs from the online one is kept in both versions. Uploading \
             also releases files saved in this folder since the last sync."
                .to_owned(),
        ],
        list: Some(("Held files", shown_paths(&review.root, &review.paths))),
        safe: "Not Now",
        act: "Upload",
        destructive: false,
    }
}

/// Asks whether to move the folder of a gone account to the Trash.
pub fn removal_question(removal: &Removal) -> Question {
    let name = root_name(&removal.root);
    let unsynced = match removal.paths.len() {
        0 => "No file in it was found to be unsynced.",
        1 => "This file is not on the server:",
        _ => "These files are not on the server:",
    };
    let shown = shown_paths(Path::new(&removal.root), &removal.paths);
    Question {
        title: format!("Remove the Folder {name}?"),
        texts: vec![
            format!("The whole folder {name} moves to the Trash."),
            unsynced.to_owned(),
        ],
        list: (!shown.is_empty()).then_some(("Unsynced files", shown)),
        safe: "Cancel",
        act: "Move to Trash",
        destructive: true,
    }
}

fn shown_paths(root: &Path, paths: &[String]) -> Vec<String> {
    paths.iter().map(|path| shown_path(root, path)).collect()
}

/// `path` relative to `root`, as [`one_line`] shows it.
pub fn shown_path(root: &Path, path: &str) -> String {
    let path = Path::new(path);
    one_line(&path.strip_prefix(root).unwrap_or(path).to_string_lossy())
}

/// `name` on one line: a control character or one that reorders text would
/// let a file's name pass for something else.
fn one_line(name: &str) -> String {
    let hides = |c: char| {
        c.is_control()
            || matches!(
                c,
                '\u{061c}'
                    | '\u{200e}'
                    | '\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
            )
    };
    name.replace(hides, "\u{fffd}")
}

/// What tells of the folder of an account that is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsyncedNotice {
    pub title: String,
    pub body: String,
    /// Whether it offers to remove the folder.
    pub removable: bool,
}

/// The name of the folder `root`, by its last component, as the drive may be
/// gone from `ListFolders` by now.
pub fn root_name(root: &str) -> String {
    let root = Path::new(root);
    let name = root.file_name().unwrap_or(root.as_os_str());
    one_line(&name.to_string_lossy())
}

/// What tells what `UnsyncedCounted` counted in `root`. `files` is -1 if the
/// service could not tell, and then it cannot remove the folder either.
/// Nothing is told for what the service does not send.
pub fn unsynced_notice(root: &str, files: i64) -> Option<UnsyncedNotice> {
    if !Path::new(root).is_absolute() {
        return None;
    }
    let name = root_name(root);
    let (title, body) = match files {
        0 => (
            format!("{name} Is No Longer Connected"),
            "The account is no longer connected. Its folder is still on this device.",
        ),
        1 => (
            format!("1 File in {name} Is Not Synced"),
            "It stays in the folder on this device.",
        ),
        2.. => (
            format!("{files} Files in {name} Are Not Synced"),
            "They stay in the folder on this device.",
        ),
        -1 => (
            format!("Could Not Check {name} for Unsynced Files"),
            "Not everything may have been uploaded. Any such files stay in the folder \
             on this device.",
        ),
        _ => return None,
    };
    Some(UnsyncedNotice {
        title,
        body: body.to_owned(),
        removable: files >= 0,
    })
}

/// A folder to remove, as the user was asked about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removal {
    pub root: String,
    /// As `ListUnsynced` sent them.
    pub paths: Vec<String>,
}

impl Removal {
    /// What `RemoveFolder` gets.
    pub fn args(&self) -> (String, Vec<String>) {
        (self.root.clone(), self.paths.clone())
    }
}

/// A call about a folder that failed. `retry` says whether the same
/// question, asked again, may get another answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// `ListUnsynced`, which only reads.
    Listing { retry: bool },
    /// `RemoveFolder`, with `UnsyncedChanged`.
    Changed,
    /// `RemoveFolder`, with any other error.
    Removing { retry: bool },
}

/// Whether a call that failed with the D-Bus error `name` may work later. Not
/// after `InvalidPath`, for a folder the service cannot remove, or without the
/// service, as a restarted one has forgotten the folder.
pub fn retry_may_work(name: Option<&str>) -> bool {
    !matches!(
        name,
        Some(
            "org.tuna.CloudDrive.Error.InvalidPath"
                | "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
        )
    )
}

/// What tells of a failed call.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub title: &'static str,
    pub body: String,
    /// The button that reads the list again.
    pub action: Option<&'static str>,
}

/// After `RemoveFolder` fails with another error than `UnsyncedChanged`, the
/// folder may be in the Trash all the same, so the text does not say where it
/// is.
pub fn refusal(name: &str, failed: Failed) -> Refusal {
    let (title, body, action) = match failed {
        Failed::Listing { retry: true } => (
            "Could Not Check Folder",
            format!("Could not list the unsynced files in {name}. Nothing was removed."),
            Some("Try Again"),
        ),
        Failed::Listing { retry: false } => (
            "Could Not Check Folder",
            format!(
                "The unsynced files in {name} can no longer be listed, so it cannot be \
                 removed here. Nothing was removed."
            ),
            None,
        ),
        Failed::Changed => (
            "Folder Was Not Removed",
            format!("The list of unsynced files in {name} changed."),
            Some("Review Again"),
        ),
        Failed::Removing { retry } => (
            "Could Not Remove Folder",
            format!("Could not finish removing {name}. Check the folder and the Trash."),
            retry.then_some("Review Again"),
        ),
    };
    Refusal {
        title,
        body,
        action,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeldStep {
    /// Post the drive's notification, in place of the one with this id.
    Post(Review, Option<u64>),
    Withdraw(u64),
}

/// The held list each drive's notification told of.
#[derive(Debug, Default)]
pub struct HeldNotices {
    told: BTreeMap<PathBuf, (Vec<String>, Option<u64>)>,
}

impl HeldNotices {
    /// What to do now that `reviews` are what is held.
    pub fn step(&mut self, reviews: &[Review]) -> Vec<HeldStep> {
        let mut steps = Vec::new();
        self.told.retain(|root, (_, id)| {
            let held = reviews.iter().any(|review| &review.root == root);
            if !held {
                steps.extend(id.map(HeldStep::Withdraw));
            }
            held
        });
        for review in reviews {
            let told = self.told.get(&review.root);
            if told.is_some_and(|(paths, _)| paths == &review.paths) {
                continue;
            }
            let replaces = told.and_then(|(_, id)| *id);
            self.told
                .insert(review.root.clone(), (review.paths.clone(), replaces));
            steps.push(HeldStep::Post(review.clone(), replaces));
        }
        steps
    }

    /// The notification posted for `root`.
    pub fn posted(&mut self, root: &Path, posted: Option<u64>) {
        if let Some((_, id)) = self.told.get_mut(root) {
            *id = posted;
        }
    }

    /// The user answered for `root`: the notification to take back. The
    /// same list is not told again.
    pub fn answered(&mut self, root: &Path) -> Option<u64> {
        self.told.get_mut(root).and_then(|(_, id)| id.take())
    }
}

pub fn open_label(folder: &Folder) -> String {
    format!("Open {}", folder.name)
}

/// The `file:` URI of `path`, escaped by GIO.
fn file_uri(path: &Path) -> String {
    gio::File::for_path(path).uri().to_string()
}

/// A file of which the service kept two versions.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Conflict {
    file: PathBuf,
    copy: PathBuf,
}

/// Whether `path` is strictly below `root`, compared by components.
fn below(root: &Path, path: &Path) -> bool {
    path.is_absolute()
        && path.components().all(|part| part != Component::ParentDir)
        && path != root
        && path.starts_with(root)
}

/// The conflict a `ConflictCreated` tells of; none unless both files are
/// below the same listed drive.
fn listed_conflict(folders: &[Folder], file: &str, copy: &str) -> Option<Conflict> {
    let (file, copy) = (Path::new(file), Path::new(copy));
    folders
        .iter()
        .any(|folder| below(&folder.root, file) && below(&folder.root, copy))
        .then(|| Conflict {
            file: file.into(),
            copy: copy.into(),
        })
}

impl Conflict {
    /// The two names, saying nothing about whose version is which: the
    /// original path can hold either.
    fn names(&self) -> String {
        format!("{} and {}", file_name(&self.file), file_name(&self.copy))
    }

    /// Both files as `file:` URIs, escaped by GIO.
    fn uris(&self) -> [String; 2] {
        [file_uri(&self.file), file_uri(&self.copy)]
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// The files the live conflict notification counts.
#[derive(Debug, Default)]
struct Conflicts {
    files: HashSet<PathBuf>,
}

impl Conflicts {
    /// Count `new` conflicts, oldest first, and give the notification's
    /// title and body. The count starts again unless the last notification
    /// is still `live`.
    fn add(&mut self, live: bool, new: &[Conflict]) -> Option<(String, String)> {
        let newest = new.last()?;
        if !live {
            self.files.clear();
        }
        self.files.extend(new.iter().map(|c| c.file.clone()));
        Some(match self.files.len() {
            1 => ("Two Versions of a File Were Kept".into(), newest.names()),
            files => (
                format!("Two Versions of {files} Files Were Kept"),
                format!("Newest: {}", file_name(&newest.file)),
            ),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ErrorStep {
    Post,
    Withdraw,
}

/// Whether the user was told that syncing fails. An episode lasts until
/// everything is up to date or the service leaves: a retry or a pause in
/// between is not news.
#[derive(Debug, Default)]
struct ErrorEpisode {
    told: bool,
}

impl ErrorEpisode {
    fn step(&mut self, service: &Service) -> Option<ErrorStep> {
        // The status is only unknown while the service is gone or new.
        let state = service.status.as_ref().map(|status| status.state.as_str());
        match state {
            None | Some(UP_TO_DATE) => {
                std::mem::take(&mut self.told).then_some(ErrorStep::Withdraw)
            }
            Some(ERROR) if service.view().visible && !self.told => {
                self.told = true;
                Some(ErrorStep::Post)
            }
            _ => None,
        }
    }
}

/// The shell's side: the tile, and what else follows the service.
pub trait Ui {
    /// Shows the service; true when its folders may have changed.
    fn show(&self, service: &Service, folders: bool);
    /// The service is followed on this connection from now on.
    fn attached(&self, _conn: &gio::DBusConnection) {}
    /// Another owner has the service's name, or none: nothing holds.
    fn left(&self) {}
    /// Whether an account that comes back matters: the next status then has
    /// the folders read again.
    fn awaits_account(&self) -> bool {
        false
    }
    /// The folders as just listed, before they count.
    fn listed(&self, _folders: &[Folder]) {}
    /// The folders are known, or a status came: read what depends on them.
    fn follow_up(&self) {}
}

impl<F: Fn(&Service, bool)> Ui for F {
    fn show(&self, service: &Service, folders: bool) {
        self(service, folders)
    }
}

/// The cloud drive service as last told, and the shell's word on it.
pub struct CloudState {
    ui: Box<dyn Ui>,
    pub service: RefCell<Service>,
    pub conn: RefCell<Option<gio::DBusConnection>>,
    /// Bumped on every read of the folders, and on every read or signal of
    /// the status and of the pause reason, so an earlier reply cannot
    /// replace a later word.
    folders_generation: Cell<u64>,
    status_generation: Cell<u64>,
    reason_generation: Cell<u64>,
    /// A read of the folders is under way.
    reading_folders: Cell<bool>,
    pub notify: Rc<NotifyUi>,
    /// Conflicts signalled, as sent, until the folders are read again.
    signalled: RefCell<Vec<(String, String)>>,
    conflicts: RefCell<Conflicts>,
    conflict_notice: Cell<Option<u64>>,
    error: RefCell<ErrorEpisode>,
    error_notice: Cell<Option<u64>>,
}

impl CloudState {
    /// A closure is a [`Ui`] that only shows the service.
    pub fn new(notify: Rc<NotifyUi>, ui: impl Ui + 'static) -> Rc<Self> {
        Rc::new(Self {
            ui: Box::new(ui),
            service: RefCell::default(),
            conn: RefCell::default(),
            folders_generation: Cell::new(0),
            status_generation: Cell::new(0),
            reason_generation: Cell::new(0),
            reading_folders: Cell::new(false),
            notify,
            signalled: RefCell::default(),
            conflicts: RefCell::default(),
            conflict_notice: Cell::new(None),
            error: RefCell::default(),
            error_notice: Cell::new(None),
        })
    }

    /// Follow the service on the session bus. Without a session bus the
    /// tile stays hidden.
    pub fn attach(self: &Rc<Self>) {
        let this = self.clone();
        gio::bus_get(
            gio::BusType::Session,
            None::<&gio::Cancellable>,
            move |conn| match conn {
                Ok(conn) => this.watch(&conn),
                Err(e) => eprintln!("{NAME}: no session bus, Cloud Drives hidden: {e}"),
            },
        );
    }

    fn watch(self: &Rc<Self>, conn: &gio::DBusConnection) {
        *self.conn.borrow_mut() = Some(conn.clone());
        let this = self.clone();
        let sub = conn.subscribe_to_signal(
            Some(BUS_NAME),
            Some(IFACE),
            Some("StatusChanged"),
            Some(OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some((state, files)) = signal.parameters.get::<(String, u32)>() else {
                    return;
                };
                bump(&this.status_generation);
                this.set_status(Status { state, files });
                // No signal tells that the folders changed: a first drive
                // is noticed by the status it brings, and so is an account
                // that is back.
                if this.service.borrow().folders.is_empty() || this.ui.awaits_account() {
                    this.read_folders();
                } else {
                    this.ui.follow_up();
                }
            },
        );
        // The subscriptions live as long as the shell.
        std::mem::forget(sub);
        let this = self.clone();
        let sub = conn.subscribe_to_signal(
            Some(BUS_NAME),
            Some(IFACE),
            Some("PauseReasonChanged"),
            Some(OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some((reason,)) = signal.parameters.get::<(String,)>() else {
                    return;
                };
                bump(&this.reason_generation);
                this.set_pause_reason(reason);
            },
        );
        std::mem::forget(sub);
        let this = self.clone();
        let sub = conn.subscribe_to_signal(
            Some(BUS_NAME),
            Some(IFACE),
            Some("ConflictCreated"),
            Some(OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some(pair) = signal.parameters.get::<(String, String)>() else {
                    return;
                };
                this.signalled.borrow_mut().push(pair);
                // One read serves all that arrive before its reply.
                if !this.reading_folders.get() {
                    this.read_folders();
                }
            },
        );
        std::mem::forget(sub);
        let this = self.clone();
        self.ui.attached(conn);
        watch_name(conn, BUS_NAME, move |owned| {
            // Another owner, or none: nothing the last one said holds.
            bump(&this.folders_generation);
            bump(&this.status_generation);
            bump(&this.reason_generation);
            this.ui.left();
            this.reading_folders.set(false);
            this.signalled.borrow_mut().clear();
            this.service.replace(Service::default());
            this.show(true);
            if owned {
                this.read_folders();
                this.read_status();
                this.read_pause_reason();
            }
        });
    }

    pub fn call(
        &self,
        method: &str,
        args: Option<&glib::Variant>,
        reply: &str,
        done: impl FnOnce(Option<glib::Variant>) + 'static,
    ) {
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        conn.call(
            Some(BUS_NAME),
            OBJECT_PATH,
            IFACE,
            method,
            args,
            glib::VariantTy::new(reply).ok(),
            gio::DBusCallFlags::NO_AUTO_START,
            CALL_TIMEOUT_MS,
            None::<&gio::Cancellable>,
            move |reply| done(reply.ok()),
        );
    }

    /// Read the drives. Without an answer the last known ones stay.
    pub fn read_folders(self: &Rc<Self>) {
        let generation = bump(&self.folders_generation);
        self.reading_folders.set(true);
        let this = self.clone();
        self.call("ListFolders", None, "(a(ss))", move |reply| {
            if this.folders_generation.get() != generation {
                return;
            }
            this.reading_folders.set(false);
            if let Some((listed,)) = reply.and_then(|v| v.get::<(Vec<(String, String)>,)>()) {
                let folders = folders(listed);
                this.ui.listed(&folders);
                // Unchanged items stay, and the keyboard focus with them.
                if this.service.borrow().folders != folders {
                    this.service.borrow_mut().folders = folders;
                    this.show(true);
                }
            }
            this.ui.follow_up();
            this.tell_conflicts();
        });
    }

    /// Tell of the conflicts signalled below the drives known now, in one
    /// notification that is updated in place. Others are ignored.
    fn tell_conflicts(&self) {
        let new: Vec<Conflict> = {
            let service = self.service.borrow();
            self.signalled
                .take()
                .iter()
                .filter_map(|(file, copy)| listed_conflict(&service.folders, file, copy))
                .collect()
        };
        let live = self
            .conflict_notice
            .get()
            .filter(|id| self.notify.is_live(*id));
        let told = self.conflicts.borrow_mut().add(live.is_some(), &new);
        let (Some((title, body)), Some(newest)) = (told, new.last()) else {
            return;
        };
        let id = self.notify.post_with_actions(
            TITLE,
            ICON,
            &title,
            &body,
            &[
                ("default".to_owned(), String::new()),
                (SHOW_CONFLICT.to_owned(), "Show Conflict".to_owned()),
            ],
            Urgency::Normal,
            live,
        );
        self.conflict_notice.set(id);
        let (Some(id), Some(conn)) = (id, self.conn.borrow().clone()) else {
            return;
        };
        let uris = newest.uris();
        let show: Rc<dyn Fn()> = Rc::new(move || show_items(&conn, &uris));
        for action in ["default", SHOW_CONFLICT] {
            self.notify.on_notification_action(id, action, show.clone());
        }
    }

    /// Tell once that syncing fails, and take that back when it is over.
    /// The service does not say which file or drive failed.
    fn tell_error(&self) {
        let step = self.error.borrow_mut().step(&self.service.borrow());
        match step {
            Some(ErrorStep::Post) => self.error_notice.set(self.notify.post_with_actions(
                TITLE,
                ICON,
                "Cloud Drives Could Not Sync",
                "Some files are not up to date.",
                &[],
                Urgency::Normal,
                None,
            )),
            Some(ErrorStep::Withdraw) => {
                if let Some(id) = self.error_notice.take() {
                    self.notify.remove_notification(id);
                }
            }
            None => {}
        }
    }

    /// Read the status. Without an answer the last known one stays.
    fn read_status(self: &Rc<Self>) {
        let generation = bump(&self.status_generation);
        let this = self.clone();
        self.call("GetStatus", None, "(su)", move |reply| {
            if this.status_generation.get() != generation {
                return;
            }
            if let Some((state, files)) = reply.and_then(|v| v.get::<(String, u32)>()) {
                this.set_status(Status { state, files });
            }
        });
    }

    fn set_status(&self, status: Status) {
        self.service.borrow_mut().status = Some(status);
        self.show(false);
    }

    /// Read why syncing is paused. Without an answer, as from a service
    /// that does not tell, the last known reason stays.
    fn read_pause_reason(self: &Rc<Self>) {
        let generation = bump(&self.reason_generation);
        let this = self.clone();
        self.call("GetPauseReason", None, "(s)", move |reply| {
            if this.reason_generation.get() != generation {
                return;
            }
            if let Some((reason,)) = reply.and_then(|v| v.get::<(String,)>()) {
                this.set_pause_reason(reason);
            }
        });
    }

    fn set_pause_reason(&self, reason: String) {
        self.service.borrow_mut().pause_reason = reason;
        self.show(false);
    }

    fn show(&self, folders: bool) {
        let service = self.service.borrow().clone();
        self.ui.show(&service, folders);
        self.tell_error();
    }

    /// Pause or resume. The tile keeps the service's last word until it
    /// confirms the change.
    pub fn clicked(self: &Rc<Self>) {
        self.show(false);
        let Some(paused) = self.service.borrow().click_sends() else {
            return;
        };
        let this = self.clone();
        self.call(
            "SetPaused",
            Some(&(paused,).to_variant()),
            "()",
            move |_| {
                this.read_status();
                this.read_pause_reason();
            },
        );
    }
}

pub fn bump(generation: &Cell<u64>) -> u64 {
    generation.set(generation.get() + 1);
    generation.get()
}

/// Open a drive's root in the file manager.
pub fn open_folder(root: &Path) {
    let context = tuna_shell_host::apps::application_launch_context();
    gio::AppInfo::launch_default_for_uri_async(
        &file_uri(root),
        Some(&context),
        None::<&gio::Cancellable>,
        |opened| {
            if let Err(e) = opened {
                eprintln!("{NAME}: could not open a cloud drive's folder: {e}");
            }
        },
    );
}

/// Select `uris` in the file manager, which the call may start.
fn show_items(conn: &gio::DBusConnection, uris: &[String]) {
    conn.call(
        Some("org.freedesktop.FileManager1"),
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1",
        "ShowItems",
        Some(&(uris, "").to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        FILE_MANAGER_TIMEOUT_MS,
        None::<&gio::Cancellable>,
        |shown| {
            // The error's text may name the files.
            if shown.is_err() {
                eprintln!("{NAME}: could not show a cloud drive conflict");
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(state: &str, files: u32) -> Service {
        Service {
            folders: folders(vec![("Work".into(), "/home/me/Work".into())]),
            status: Some(Status {
                state: state.into(),
                files,
            }),
            pause_reason: String::new(),
            held: BTreeMap::new(),
        }
    }

    fn with_reason(state: &str, reason: &str) -> Service {
        Service {
            pause_reason: reason.into(),
            ..service(state, 3)
        }
    }

    #[test]
    fn cloud_drives_tile_tells_each_state() {
        for (state, files, checked, subtitle) in [
            ("up-to-date", 0, true, "Up to date"),
            ("syncing", 1, true, "Syncing 1 file"),
            ("syncing", 3, true, "Syncing 3 files"),
            ("paused", 3, false, "Paused"),
            ("offline", 2, true, "Offline"),
            ("error", 1, true, "Sync error"),
        ] {
            let expected = View {
                visible: true,
                checked,
                subtitle: Some(subtitle.into()),
            };
            assert_eq!(service(state, files).view(), expected, "{state} {files}");
        }
    }

    #[test]
    fn cloud_drives_unknown_state_has_no_subtitle() {
        let view = service("defragmenting", 7).view();
        assert!(view.visible && view.checked);
        assert_eq!(view.subtitle, None);
    }

    #[test]
    fn cloud_drives_tile_needs_an_owner_a_folder_and_a_status() {
        // No owner: nothing is known.
        assert!(!Service::default().view().visible);
        let mut no_folders = service("up-to-date", 0);
        no_folders.folders.clear();
        assert!(!no_folders.view().visible);
        let mut no_status = service("up-to-date", 0);
        no_status.status = None;
        assert!(!no_status.view().visible);
        assert_eq!(no_status.click_sends(), None);
    }

    #[test]
    fn cloud_drives_click_sends_the_opposite() {
        for state in ["up-to-date", "syncing", "offline", "error", "unknown"] {
            assert_eq!(service(state, 1).click_sends(), Some(true), "{state}");
            assert_eq!(service(state, 1).pause_label(), "Pause Syncing");
        }
        assert_eq!(service("paused", 1).click_sends(), Some(false));
        assert_eq!(service("paused", 1).pause_label(), "Resume Syncing");
    }

    #[test]
    fn cloud_drives_paused_tile_tells_the_reason() {
        for (reason, subtitle) in [
            ("metered", "Metered"),
            ("power-saver", "Power saver"),
            ("user", "Paused"),
            // Not told, as by an older service.
            ("", "Paused"),
            ("solar-flare", "Paused"),
        ] {
            let expected = View {
                visible: true,
                checked: false,
                subtitle: Some(subtitle.into()),
            };
            assert_eq!(with_reason("paused", reason).view(), expected, "{reason}");
        }
    }

    /// The split tile gives its subtitle about 86px and ellipsizes the
    /// rest, which the nested proof's accessible names cannot show.
    /// "Syncing 3 files" fits, so a pause subtitle is no longer than that.
    #[test]
    fn cloud_drives_pause_subtitles_fit_the_tile() {
        let fits = "Syncing 3 files".len();
        for reason in ["metered", "power-saver", "user", "", "solar-flare"] {
            let subtitle = with_reason("paused", reason).view().subtitle.unwrap();
            assert!(subtitle.len() <= fits, "{reason}: {subtitle:?} is cut off");
        }
    }

    #[test]
    fn cloud_drives_reason_is_ignored_unless_paused() {
        for state in ["up-to-date", "syncing", "offline", "error", "unknown"] {
            for reason in ["metered", "power-saver", "user", "solar-flare"] {
                assert_eq!(
                    with_reason(state, reason).view(),
                    service(state, 3).view(),
                    "{state} {reason}"
                );
            }
        }
    }

    #[test]
    fn cloud_drives_click_overrides_an_automatic_pause() {
        for reason in ["metered", "power-saver"] {
            let paused = with_reason("paused", reason);
            assert!(!paused.view().checked, "{reason}");
            assert_eq!(paused.click_sends(), Some(false), "{reason}");
            assert_eq!(paused.pause_label(), "Resume Syncing", "{reason}");
        }
    }

    #[test]
    fn cloud_drives_ignore_a_root_that_is_not_absolute() {
        let listed = |root: &str| ("Drive".to_owned(), root.to_owned());
        let kept = folders(vec![
            listed("Drive"),
            listed("../Drive"),
            listed(""),
            listed("file:///home/me/Drive"),
            listed("/home/me/Drive"),
        ]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].root, Path::new("/home/me/Drive"));
    }

    #[test]
    fn cloud_drives_open_an_escaped_file_uri() {
        assert_eq!(
            file_uri(Path::new("/home/me/Work #1 100%?")),
            "file:///home/me/Work%20%231%20100%25%3F"
        );
        let folder = Folder {
            name: "<b>Work</b>".into(),
            root: "/home/me/Work".into(),
        };
        assert_eq!(open_label(&folder), "Open <b>Work</b>");
    }

    fn conflict(file: &str, copy: &str) -> Conflict {
        Conflict {
            file: file.into(),
            copy: copy.into(),
        }
    }

    #[test]
    fn cloud_drives_conflict_must_lie_below_one_listed_root() {
        let folders = folders(vec![
            ("Work".into(), "/home/me/Work".into()),
            ("Home".into(), "/home/me/Home".into()),
        ]);
        let accepted = |file: &str, copy: &str| listed_conflict(&folders, file, copy);
        assert_eq!(
            accepted("/home/me/Work/a/x.txt", "/home/me/Work/a/x (copy).txt"),
            Some(conflict(
                "/home/me/Work/a/x.txt",
                "/home/me/Work/a/x (copy).txt"
            ))
        );
        let good = "/home/me/Work/x.txt";
        for bad in [
            // Outside every root, and in another one.
            "/etc/passwd",
            "/home/me/Home/x.txt",
            // A sibling with the same name prefix.
            "/home/me/Work2/x.txt",
            // The root itself.
            "/home/me/Work",
            "/home/me/Work/",
            "/home/me/Work/../Work/x.txt",
            "/home/me/Work/../../../etc/passwd",
            "Work/x.txt",
            "file:///home/me/Work/x.txt",
            "",
        ] {
            assert_eq!(accepted(bad, good), None, "{bad}");
            assert_eq!(accepted(good, bad), None, "{bad}");
        }
        assert_eq!(listed_conflict(&[], good, good), None);
    }

    #[test]
    fn cloud_drives_conflicts_share_one_notification_with_a_count() {
        let mut told = Conflicts::default();
        let first = conflict("/d/a.txt", "/d/a (copy).txt");
        assert_eq!(
            told.add(false, std::slice::from_ref(&first)),
            Some((
                "Two Versions of a File Were Kept".into(),
                "a.txt and a (copy).txt".into()
            ))
        );
        let more = [
            conflict("/d/b.txt", "/d/b (copy).txt"),
            conflict("/d/sub/c.txt", "/d/sub/c (copy).txt"),
        ];
        assert_eq!(
            told.add(true, &more),
            Some((
                "Two Versions of 3 Files Were Kept".into(),
                "Newest: c.txt".into()
            ))
        );
        // The same file again is not one more file.
        assert_eq!(
            told.add(true, &more[..1]).map(|(title, _)| title),
            Some("Two Versions of 3 Files Were Kept".into())
        );
        // Dismissed or acted on: from one again.
        assert_eq!(
            told.add(false, &[first]).map(|(title, _)| title),
            Some("Two Versions of a File Were Kept".into())
        );
        assert_eq!(told.add(true, &[]), None);
    }

    #[test]
    fn cloud_drives_conflict_names_stay_plain_text_without_paths() {
        let named = conflict("/d/secret/<b>x & y.txt", "/d/secret/<i>z.txt");
        let (_, body) = Conflicts::default().add(false, &[named]).unwrap();
        assert_eq!(body, "<b>x & y.txt and <i>z.txt");
    }

    #[test]
    fn cloud_drives_show_both_versions_by_escaped_uri() {
        assert_eq!(
            conflict("/d/My #1 100%", "/d/My #1 100% (copy)").uris(),
            [
                "file:///d/My%20%231%20100%25",
                "file:///d/My%20%231%20100%25%20(copy)"
            ]
        );
    }

    /// What each of `states` in turn does to the error notification.
    fn error_steps(states: &[&str]) -> Vec<Option<ErrorStep>> {
        let mut episode = ErrorEpisode::default();
        states
            .iter()
            .map(|state| episode.step(&service(state, 1)))
            .collect()
    }

    #[test]
    fn cloud_drives_error_is_told_once_until_up_to_date() {
        use ErrorStep::{Post, Withdraw};
        assert_eq!(
            error_steps(&["error", "syncing", "error", "paused", "offline", "error"]),
            [Some(Post), None, None, None, None, None]
        );
        assert_eq!(
            error_steps(&["error", "error", "up-to-date", "up-to-date", "error"]),
            [Some(Post), None, Some(Withdraw), None, Some(Post)]
        );
        assert_eq!(error_steps(&["up-to-date", "syncing"]), [None, None]);
    }

    #[test]
    fn cloud_drives_error_needs_the_tile_and_ends_with_the_service() {
        let mut episode = ErrorEpisode::default();
        let mut no_folders = service("error", 1);
        no_folders.folders.clear();
        assert_eq!(episode.step(&no_folders), None);
        assert_eq!(episode.step(&service("error", 1)), Some(ErrorStep::Post));
        // The last folder going does not end the episode.
        assert_eq!(episode.step(&no_folders), None);
        assert_eq!(episode.step(&service("error", 1)), None);
        assert_eq!(episode.step(&Service::default()), Some(ErrorStep::Withdraw));
        assert_eq!(episode.step(&service("error", 1)), Some(ErrorStep::Post));
    }

    fn holding(paths: &[&str]) -> Service {
        let mut held = service("up-to-date", 0);
        let paths = paths.iter().map(|path| (*path).to_owned()).collect();
        held.held.insert("/home/me/Work".into(), paths);
        held
    }

    #[test]
    fn cloud_drives_held_menu_item_counts_and_names_the_drive() {
        assert_eq!(review_label("Work", 1), "Review 1 Held File in Work");
        assert_eq!(review_label("<b>Work", 3), "Review 3 Held Files in <b>Work");
    }

    #[test]
    fn cloud_drives_held_files_of_listed_drives_only() {
        let held = holding(&["/home/me/Work/a.txt", "/home/me/Work/sub/b.txt"]);
        let reviews = held.reviews();
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].name, "Work");
        assert_eq!(reviews[0].paths.len(), 2);
        let mut unlisted = held.clone();
        unlisted.folders.clear();
        assert!(unlisted.reviews().is_empty());
        assert!(holding(&[]).reviews().is_empty());
        // A list that cannot be shown whole is not offered at all.
        for bad in ["/etc/passwd", "/home/me/Work", "/home/me/Work/../x", "x"] {
            let held = holding(&["/home/me/Work/a.txt", bad]);
            assert!(held.reviews().is_empty(), "{bad}");
        }
    }

    #[test]
    fn cloud_drives_held_paths_show_relative_to_the_root_on_one_line() {
        let shown = |path: &str| shown_path(Path::new("/home/me/Work"), path);
        assert_eq!(shown("/home/me/Work/sub/<b> & #1.txt"), "sub/<b> & #1.txt");
        assert_eq!(shown("/home/me/Work/a\nb\u{202e}c"), "a\u{fffd}b\u{fffd}c");
        for mark in ['\u{061c}', '\u{200e}', '\u{200f}'] {
            assert_eq!(shown(&format!("/home/me/Work/a{mark}b")), "a\u{fffd}b");
        }
    }

    #[test]
    fn cloud_drives_unsynced_tells_only_a_count_or_a_failed_check() {
        for files in [0, 1, 7, -1, i64::MAX] {
            assert!(unsynced_notice("/home/me/Work", files).is_some(), "{files}");
        }
        for files in [-2, i64::MIN] {
            assert_eq!(unsynced_notice("/home/me/Work", files), None, "{files}");
        }
        for root in ["", "Work", "../Work", "file:///home/me/Work"] {
            assert_eq!(unsynced_notice(root, 0), None, "{root}");
            assert_eq!(unsynced_notice(root, 3), None, "{root}");
            assert_eq!(unsynced_notice(root, -1), None, "{root}");
        }
    }

    fn told(title: &str, body: &str, removable: bool) -> Option<UnsyncedNotice> {
        Some(UnsyncedNotice {
            title: title.into(),
            body: body.into(),
            removable,
        })
    }

    #[test]
    fn cloud_drives_unsynced_count_offers_removal_and_says_the_files_stay() {
        let notice = |files| unsynced_notice("/home/me/Work", files);
        assert_eq!(
            notice(1),
            told(
                "1 File in Work Is Not Synced",
                "It stays in the folder on this device.",
                true
            )
        );
        assert_eq!(
            notice(3),
            told(
                "3 Files in Work Are Not Synced",
                "They stay in the folder on this device.",
                true
            )
        );
    }

    #[test]
    fn cloud_drives_unsynced_none_tells_of_the_kept_folder() {
        assert_eq!(
            unsynced_notice("/home/me/Work", 0),
            told(
                "Work Is No Longer Connected",
                "The account is no longer connected. Its folder is still on this device.",
                true
            )
        );
    }

    /// Both calls fail when the unsynced files cannot be told.
    #[test]
    fn cloud_drives_unsynced_unknown_offers_no_removal() {
        assert_eq!(
            unsynced_notice("/home/me/Work", -1),
            told(
                "Could Not Check Work for Unsynced Files",
                "Not everything may have been uploaded. Any such files stay in the folder \
                 on this device.",
                false
            )
        );
    }

    #[test]
    fn cloud_drives_unsynced_names_the_folder_as_one_line_of_plain_text() {
        let title = |root: &str| unsynced_notice(root, 1).unwrap().title;
        assert_eq!(
            title("/home/me/secret/<b>x & #1/"),
            "1 File in <b>x & #1 Is Not Synced"
        );
        assert_eq!(
            title("/d/a\nb\u{202e}c\u{061c}d\u{200e}e\u{200f}f\u{2066}g"),
            "1 File in a\u{fffd}b\u{fffd}c\u{fffd}d\u{fffd}e\u{fffd}f\u{fffd}g Is Not Synced"
        );
        // Without a last component, the root itself.
        assert_eq!(title("/"), "1 File in / Is Not Synced");
    }

    #[test]
    fn cloud_drives_removal_sends_back_exactly_the_listed_strings() {
        let listed = vec![
            "/home/me/Work/b\nc".to_owned(),
            "/home/me/Work/a\u{202e}".to_owned(),
            "/elsewhere".to_owned(),
        ];
        let removal = Removal {
            root: "/home/me/Work/".into(),
            paths: listed.clone(),
        };
        assert_eq!(removal.args(), ("/home/me/Work/".to_owned(), listed));
    }

    #[test]
    fn cloud_drives_removal_refusals_say_what_is_known() {
        let changed = refusal("Work", Failed::Changed);
        assert_eq!(changed.action, Some("Review Again"));
        assert_eq!(changed.body, "The list of unsynced files in Work changed.");
        // The folder may be in the Trash already: nothing says where it is.
        for (retry, action) in [(true, Some("Review Again")), (false, None)] {
            let failed = refusal("Work", Failed::Removing { retry });
            assert_eq!(failed.action, action);
            assert_eq!(
                failed.body,
                "Could not finish removing Work. Check the folder and the Trash."
            );
        }
    }

    /// `ListUnsynced` only reads, so nothing sends the user to the Trash.
    #[test]
    fn cloud_drives_removal_failed_list_says_nothing_was_removed() {
        for (retry, action) in [(true, Some("Try Again")), (false, None)] {
            let told = refusal("Work", Failed::Listing { retry });
            assert_eq!(told.action, action);
            assert!(told.body.contains("Work"), "{}", told.body);
            assert!(told.body.ends_with("Nothing was removed."), "{}", told.body);
            assert!(!told.body.contains("Trash"), "{}", told.body);
        }
    }

    #[test]
    fn cloud_drives_removal_retries_only_where_it_can_work() {
        for name in [
            "org.tuna.CloudDrive.Error.InvalidPath",
            "org.freedesktop.DBus.Error.ServiceUnknown",
            "org.freedesktop.DBus.Error.NameHasNoOwner",
        ] {
            assert!(!retry_may_work(Some(name)), "{name}");
        }
        for name in [
            Some("org.tuna.CloudDrive.Error.Failed"),
            Some("org.freedesktop.DBus.Error.NoReply"),
            None,
        ] {
            assert!(retry_may_work(name), "{name:?}");
        }
    }

    #[test]
    fn cloud_drives_upload_sends_exactly_the_listed_paths() {
        let paths = ["/home/me/Work/b\nc", "/home/me/Work/a.txt"];
        let review = holding(&paths).reviews().remove(0);
        let (root, sent) = review.accept_args();
        assert_eq!(root, "/home/me/Work");
        assert_eq!(sent, paths);
    }

    #[test]
    fn cloud_drives_held_files_are_told_once_per_list() {
        let mut told = HeldNotices::default();
        let one = holding(&["/home/me/Work/a"]).reviews();
        let two = holding(&["/home/me/Work/a", "/home/me/Work/b"]).reviews();
        let root = PathBuf::from("/home/me/Work");
        assert_eq!(told.step(&[]), []);
        assert_eq!(told.step(&one), [HeldStep::Post(one[0].clone(), None)]);
        told.posted(&root, Some(7));
        assert_eq!(told.step(&one), []);
        assert_eq!(told.step(&two), [HeldStep::Post(two[0].clone(), Some(7))]);
        told.posted(&root, Some(8));
        assert_eq!(told.step(&[]), [HeldStep::Withdraw(8)]);
        assert_eq!(told.step(&[]), []);
        // Held again, as after the service returns.
        assert_eq!(told.step(&one), [HeldStep::Post(one[0].clone(), None)]);
        told.posted(&root, Some(9));
        // Taken back on Upload, and not posted again for the same list.
        assert_eq!(told.answered(&root), Some(9));
        assert_eq!(told.step(&one), []);
        assert_eq!(told.step(&[]), []);
    }

    #[test]
    fn the_questions_name_the_folder_and_list_what_is_sent() {
        let review = Review {
            name: "Work".into(),
            root: "/home/me/Work".into(),
            paths: vec!["/home/me/Work/a/b.txt".into()],
        };
        assert_eq!(
            held_notice(&review).0,
            "A File in Work Is Held",
            "one file is not several"
        );
        let held = held_question(&review);
        assert_eq!(held.title, "Upload Held Files to Work?");
        assert_eq!(held.list, Some(("Held files", vec!["a/b.txt".into()])));
        assert!(!held.destructive);

        let mut removal = Removal {
            root: "/home/me/Work".into(),
            paths: review.paths,
        };
        let gone = removal_question(&removal);
        assert_eq!(gone.title, "Remove the Folder Work?");
        assert_eq!(gone.texts[1], "This file is not on the server:");
        assert_eq!(gone.list, Some(("Unsynced files", vec!["a/b.txt".into()])));
        assert!(gone.destructive);
        removal.paths.clear();
        let gone = removal_question(&removal);
        assert_eq!(gone.list, None);
        assert_eq!(gone.texts[1], "No file in it was found to be unsynced.");
    }
}
