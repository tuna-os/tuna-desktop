//! The Cloud Drives toggle, a Tuna addition beyond GNOME 51 (#1978):
//! the overall state of the cloud drive service on the session bus
//! (`org.tuna.CloudDrive1`, docs/adr/0020-cloud-drive-service.md).
//!
//! The tile shows while the service owns its bus name, lists at least one
//! folder and has told its status. It is checked while syncing is not
//! paused, and a click sends the opposite with `SetPaused`. While paused,
//! the subtitle tells whether the service did so by itself, for a metered
//! connection or power saver; a click then overrides that. The menu does
//! the same and opens each drive's folder. The shell never starts the
//! service, so a session without one has no tile.
//!
//! It also posts notifications: one for the conflicts the service
//! signals, whose Show Conflict selects both versions in the file manager,
//! one for each time syncing starts to fail, one for each new list of
//! held files, and one for what was left unsynced in the folder of an
//! account that was switched off or removed (`UnsyncedCounted`).
//!
//! That last one's Remove Folder opens a dialog with what `ListUnsynced`
//! returns, and only its Move to Trash sends `RemoveFolder`, with exactly
//! those paths.
//!
//! Held files were in a drive's folder before the service could tell whose
//! they were (`ListHeld`). The menu and that notification's Review open a
//! dialog that lists them, and only its Upload sends `AcceptLocalFiles`,
//! with exactly the paths it shows.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;
use tuna_shell_host::notifications::Urgency;

use crate::mount_operation::{button_box, card, close_window, dialog_button, modal_window};
use crate::notify::NotifyUi;
use crate::services::{self, Tile};

const BUS_NAME: &str = "org.tuna.CloudDrive";
const OBJECT_PATH: &str = "/org/tuna/CloudDrive";
const IFACE: &str = "org.tuna.CloudDrive1";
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
const REVIEW: &str = "review";
const HELD_CHANGED: &str = "org.tuna.CloudDrive.Error.HeldChanged";
const REMOVE_FOLDER: &str = "remove-folder";
const UNSYNCED_CHANGED: &str = "org.tuna.CloudDrive.Error.UnsyncedChanged";

/// One drive from `ListFolders`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Folder {
    name: String,
    root: PathBuf,
}

/// `GetStatus` and `StatusChanged`: the state, and the number of files
/// syncing or waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Status {
    state: String,
    files: u32,
}

/// What the service last said. Empty while nothing owns its name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Service {
    folders: Vec<Folder>,
    status: Option<Status>,
    /// `GetPauseReason` and `PauseReasonChanged`; empty until told. It only
    /// counts while the state is paused.
    pause_reason: String,
    /// `ListHeld` of the listed drives that hold files, by root, as sent.
    held: BTreeMap<PathBuf, Vec<String>>,
}

/// What the tile shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct View {
    visible: bool,
    checked: bool,
    subtitle: Option<String>,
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
    fn view(&self) -> View {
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
    fn reviews(&self) -> Vec<Review> {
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
    fn pause_label(&self) -> &'static str {
        if self.click_sends() == Some(false) {
            "Resume Syncing"
        } else {
            "Pause Syncing"
        }
    }
}

/// The held files of one listed drive.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Review {
    name: String,
    root: PathBuf,
    /// As `ListHeld` sent them.
    paths: Vec<String>,
}

impl Review {
    /// What `AcceptLocalFiles` gets: the root and exactly the listed paths.
    fn accept_args(&self) -> (String, Vec<String>) {
        // The root came as a string, so nothing is lost.
        (self.root.to_string_lossy().into_owned(), self.paths.clone())
    }
}

fn review_label(name: &str, files: usize) -> String {
    let noun = if files == 1 { "File" } else { "Files" };
    format!("Review {files} Held {noun} in {name}")
}

/// `path` relative to `root`, as [`one_line`] shows it.
fn shown_path(root: &Path, path: &str) -> String {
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
struct UnsyncedNotice {
    title: String,
    body: String,
    /// Whether it offers to remove the folder.
    removable: bool,
}

/// The name of the folder `root`, by its last component, as the drive may be
/// gone from `ListFolders` by now.
fn root_name(root: &str) -> String {
    let root = Path::new(root);
    let name = root.file_name().unwrap_or(root.as_os_str());
    one_line(&name.to_string_lossy())
}

/// What tells what `UnsyncedCounted` counted in `root`. `files` is -1 if the
/// service could not tell, and then it cannot remove the folder either.
/// Nothing is told for what the service does not send.
fn unsynced_notice(root: &str, files: i64) -> Option<UnsyncedNotice> {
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
struct Removal {
    root: String,
    /// As `ListUnsynced` sent them.
    paths: Vec<String>,
}

impl Removal {
    /// What `RemoveFolder` gets.
    fn args(&self) -> (String, Vec<String>) {
        (self.root.clone(), self.paths.clone())
    }
}

/// A call about a folder that failed. `retry` says whether the same
/// question, asked again, may get another answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failed {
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
fn retry_may_work(name: Option<&str>) -> bool {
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
struct Refusal {
    title: &'static str,
    body: String,
    /// The button that reads the list again.
    action: Option<&'static str>,
}

/// After `RemoveFolder` fails with another error than `UnsyncedChanged`, the
/// folder may be in the Trash all the same, so the text does not say where it
/// is.
fn refusal(name: &str, failed: Failed) -> Refusal {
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
enum HeldStep {
    /// Post the drive's notification, in place of the one with this id.
    Post(Review, Option<u64>),
    Withdraw(u64),
}

/// The held list each drive's notification told of.
#[derive(Debug, Default)]
struct HeldNotices {
    told: BTreeMap<PathBuf, (Vec<String>, Option<u64>)>,
}

impl HeldNotices {
    /// What to do now that `reviews` are what is held.
    fn step(&mut self, reviews: &[Review]) -> Vec<HeldStep> {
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
    fn posted(&mut self, root: &Path, posted: Option<u64>) {
        if let Some((_, id)) = self.told.get_mut(root) {
            *id = posted;
        }
    }

    /// The user answered for `root`: the notification to take back. The
    /// same list is not told again.
    fn answered(&mut self, root: &Path) -> Option<u64> {
        self.told.get_mut(root).and_then(|(_, id)| id.take())
    }
}

fn open_label(folder: &Folder) -> String {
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

/// A menu item with plain text. A long name is cut short rather than
/// widening the panel.
fn menu_item() -> (gtk::Button, gtk::Label) {
    let label = gtk::Label::new(None);
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_max_width_chars(1);
    label.set_single_line_mode(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let button = gtk::Button::builder().child(&label).build();
    button.add_css_class("qs-menu-item");
    (button, label)
}

fn set_item_label(button: &gtk::Button, label: &gtk::Label, text: &str) {
    label.set_text(text);
    button.update_property(&[gtk::accessible::Property::Label(text)]);
}

/// The Cloud Drives tile and its menu, following the service.
pub struct CloudDrives {
    tile: Tile,
    pause: gtk::Button,
    pause_label: gtk::Label,
    folder_items: gtk::Box,
    held_items: gtk::Box,
    /// The labels and roots of the items in `held_items`.
    held_listed: RefCell<Vec<(String, PathBuf)>>,
    app: gtk::Application,
    /// Closes the quick settings panel.
    close_panel: Box<dyn Fn()>,
    service: RefCell<Service>,
    conn: RefCell<Option<gio::DBusConnection>>,
    /// Bumped on every read of the folders, and on every read or signal of
    /// the status and of the pause reason, so an earlier reply cannot
    /// replace a later word.
    folders_generation: Cell<u64>,
    status_generation: Cell<u64>,
    reason_generation: Cell<u64>,
    held_generation: Cell<u64>,
    /// Bumped when the service's name changes hands.
    owner_generation: Cell<u64>,
    /// A read of the folders is under way.
    reading_folders: Cell<bool>,
    notify: Rc<NotifyUi>,
    /// Conflicts signalled, as sent, until the folders are read again.
    signalled: RefCell<Vec<(String, String)>>,
    conflicts: RefCell<Conflicts>,
    conflict_notice: Cell<Option<u64>>,
    error: RefCell<ErrorEpisode>,
    error_notice: Cell<Option<u64>>,
    held_notices: RefCell<HeldNotices>,
    /// What was last posted for the folder of a gone account, by root. It
    /// outlives the drive and the service.
    unsynced_notices: RefCell<BTreeMap<PathBuf, u64>>,
    /// The `ListUnsynced` or `RemoveFolder` under way for each root. A reply
    /// whose number is not here any more is dropped.
    removals: RefCell<BTreeMap<PathBuf, u64>>,
    removal_number: Cell<u64>,
    /// The Remove Folder dialog, and the root it is for.
    removal_dialog: RefCell<Option<(PathBuf, Dialog)>>,
    /// Told that an Upload did not work.
    refused_notice: Cell<Option<u64>>,
    /// Drives whose `AcceptLocalFiles` has no answer yet.
    accepting: RefCell<BTreeSet<PathBuf>>,
    /// The Review dialog, and the root it is for.
    dialog: RefCell<Option<(PathBuf, Dialog)>>,
}

impl CloudDrives {
    /// The menu's items go into `section`. The tile starts hidden.
    pub fn new(
        app: &gtk::Application,
        tile: Tile,
        section: &gtk::Box,
        notify: Rc<NotifyUi>,
        close_panel: impl Fn() + 'static,
    ) -> Rc<Self> {
        tile.present(false);
        let (pause, pause_label) = menu_item();
        section.append(&pause);
        let held_items = gtk::Box::new(gtk::Orientation::Vertical, 0);
        section.append(&held_items);
        let folder_items = gtk::Box::new(gtk::Orientation::Vertical, 0);
        section.append(&folder_items);
        let this = Rc::new(Self {
            tile,
            pause,
            pause_label,
            folder_items,
            held_items,
            held_listed: RefCell::default(),
            app: app.clone(),
            close_panel: Box::new(close_panel),
            service: RefCell::default(),
            conn: RefCell::default(),
            folders_generation: Cell::new(0),
            status_generation: Cell::new(0),
            reason_generation: Cell::new(0),
            held_generation: Cell::new(0),
            owner_generation: Cell::new(0),
            reading_folders: Cell::new(false),
            notify,
            signalled: RefCell::default(),
            conflicts: RefCell::default(),
            conflict_notice: Cell::new(None),
            error: RefCell::default(),
            error_notice: Cell::new(None),
            held_notices: RefCell::default(),
            unsynced_notices: RefCell::default(),
            removals: RefCell::default(),
            removal_number: Cell::new(0),
            removal_dialog: RefCell::default(),
            refused_notice: Cell::new(None),
            accepting: RefCell::default(),
            dialog: RefCell::default(),
        });
        let weak = Rc::downgrade(&this);
        this.tile.on_user_toggle(move |_| {
            if let Some(this) = weak.upgrade() {
                this.clicked();
            }
        });
        let weak = Rc::downgrade(&this);
        this.pause.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.clicked();
            }
        });
        this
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
                Err(e) => eprintln!("tuna-shell-gtk: no session bus, Cloud Drives hidden: {e}"),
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
                if this.service.borrow().folders.is_empty() || this.removal_pending() {
                    this.read_folders();
                } else {
                    this.read_held();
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
        let sub = conn.subscribe_to_signal(
            Some(BUS_NAME),
            Some(IFACE),
            Some("HeldFilesChanged"),
            Some(OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            // The folder may be new or gone: the reply reads the held files.
            move |_| this.read_folders(),
        );
        std::mem::forget(sub);
        let this = self.clone();
        let sub = conn.subscribe_to_signal(
            Some(BUS_NAME),
            Some(IFACE),
            Some("UnsyncedCounted"),
            Some(OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some((root, files)) = signal.parameters.get::<(String, i64)>() {
                    this.tell_unsynced(&root, files);
                }
            },
        );
        std::mem::forget(sub);
        let this = self.clone();
        services::watch_name(conn, BUS_NAME, move |owned| {
            // Another owner, or none: nothing the last one said holds.
            bump(&this.folders_generation);
            bump(&this.status_generation);
            bump(&this.reason_generation);
            bump(&this.held_generation);
            bump(&this.owner_generation);
            this.accepting.borrow_mut().clear();
            this.close_dialog();
            // A restarted service has forgotten what can be removed.
            this.close_removal();
            this.removals.borrow_mut().clear();
            if let Some(id) = this.refused_notice.take() {
                this.notify.remove_notification(id);
            }
            this.reading_folders.set(false);
            this.signalled.borrow_mut().clear();
            this.service.replace(Service::default());
            this.show_folders();
            this.show_held();
            this.show();
            if owned {
                this.read_folders();
                this.read_status();
                this.read_pause_reason();
            }
        });
    }

    fn call(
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
                this.accounts_back(&folders);
                // Unchanged items stay, and the keyboard focus with them.
                if this.service.borrow().folders != folders {
                    this.service.borrow_mut().folders = folders;
                    this.show_folders();
                    this.show();
                    this.forget_unlisted();
                }
            }
            this.read_held();
            this.tell_conflicts();
        });
    }

    /// Read the held files of each listed drive. Without an answer the last
    /// known list stays.
    fn read_held(self: &Rc<Self>) {
        let generation = bump(&self.held_generation);
        let folders = self.service.borrow().folders.clone();
        for folder in folders {
            let root = folder.root.to_string_lossy().into_owned();
            let this = self.clone();
            self.call(
                "ListHeld",
                Some(&(root,).to_variant()),
                "(as)",
                move |reply| {
                    if this.held_generation.get() != generation {
                        return;
                    }
                    if let Some((paths,)) = reply.and_then(|v| v.get::<(Vec<String>,)>()) {
                        this.set_held(folder.root, paths);
                    }
                },
            );
        }
    }

    fn set_held(self: &Rc<Self>, root: PathBuf, paths: Vec<String>) {
        {
            let mut service = self.service.borrow_mut();
            if !service.folders.iter().any(|folder| folder.root == root) {
                return;
            }
            if paths.is_empty() {
                service.held.remove(&root);
            } else {
                service.held.insert(root, paths);
            }
        }
        self.show_held();
    }

    /// Drop what is held for, and asked about, drives no longer listed.
    fn forget_unlisted(self: &Rc<Self>) {
        let roots: BTreeSet<PathBuf> = {
            let service = self.service.borrow();
            service.folders.iter().map(|f| f.root.clone()).collect()
        };
        self.service
            .borrow_mut()
            .held
            .retain(|root, _| roots.contains(root));
        let asked = self.dialog.borrow().as_ref().map(|(root, _)| root.clone());
        if asked.is_some_and(|root| !roots.contains(&root)) {
            self.close_dialog();
        }
        self.show_held();
    }

    /// The menu's Review items, and the notifications.
    fn show_held(self: &Rc<Self>) {
        let reviews = self.service.borrow().reviews();
        let listed: Vec<(String, PathBuf)> = reviews
            .iter()
            .filter(|review| !self.accepting.borrow().contains(&review.root))
            .map(|review| {
                let label = review_label(&review.name, review.paths.len());
                (label, review.root.clone())
            })
            .collect();
        // Unchanged items stay, and the keyboard focus with them.
        if *self.held_listed.borrow() != listed {
            while let Some(child) = self.held_items.first_child() {
                self.held_items.remove(&child);
            }
            for (text, root) in &listed {
                let (button, label) = menu_item();
                set_item_label(&button, &label, text);
                let weak = Rc::downgrade(self);
                let root = root.clone();
                button.connect_clicked(move |_| {
                    if let Some(this) = weak.upgrade() {
                        (this.close_panel)();
                        this.review(&root);
                    }
                });
                self.held_items.append(&button);
            }
            self.held_listed.replace(listed);
        }
        self.tell_held(&reviews);
    }

    fn tell_held(self: &Rc<Self>, reviews: &[Review]) {
        let steps = self.held_notices.borrow_mut().step(reviews);
        for step in steps {
            match step {
                HeldStep::Withdraw(id) => self.notify.remove_notification(id),
                HeldStep::Post(review, replaces) => {
                    let live = replaces.filter(|id| self.notify.is_live(*id));
                    // One the user dismissed or used may still be listed.
                    if let (Some(old), None) = (replaces, live) {
                        self.notify.remove_notification(old);
                    }
                    let (title, body) = match review.paths.len() {
                        1 => (
                            format!("A File in {} Is Held", review.name),
                            "Review it before it is uploaded.".to_owned(),
                        ),
                        files => (
                            format!("{files} Files in {} Are Held", review.name),
                            "Review them before they are uploaded.".to_owned(),
                        ),
                    };
                    let id = self.post_review(&title, &body, &review.root, live);
                    self.held_notices.borrow_mut().posted(&review.root, id);
                }
            }
        }
    }

    /// A notification whose Review opens the dialog for `root`.
    fn post_review(
        self: &Rc<Self>,
        title: &str,
        body: &str,
        root: &Path,
        replaces: Option<u64>,
    ) -> Option<u64> {
        let id = self.notify.post_with_actions(
            TITLE,
            ICON,
            title,
            body,
            &[
                ("default".to_owned(), String::new()),
                (REVIEW.to_owned(), "Review".to_owned()),
            ],
            Urgency::Normal,
            replaces,
        )?;
        let weak = Rc::downgrade(self);
        let root = root.to_owned();
        let open: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(this) = weak.upgrade() {
                this.review(&root);
            }
        });
        for action in ["default", REVIEW] {
            self.notify.on_notification_action(id, action, open.clone());
        }
        Some(id)
    }

    /// Ask about the files held in `root` now.
    fn review(self: &Rc<Self>, root: &Path) {
        if self.accepting.borrow().contains(root) {
            return;
        }
        let reviews = self.service.borrow().reviews();
        let Some(review) = reviews.into_iter().find(|r| r.root == root) else {
            return;
        };
        self.close_dialog();
        self.set_removal_aside();
        let weak = Rc::downgrade(self);
        let asked = review.clone();
        let dialog = held_dialog(&self.app, &review, move |upload| {
            if let Some(this) = weak.upgrade() {
                this.close_dialog();
                if upload {
                    this.upload(&asked);
                }
            }
        });
        dialog.open();
        self.dialog.replace(Some((review.root, dialog)));
    }

    fn close_dialog(&self) {
        let open = self.dialog.take();
        if let Some((_, dialog)) = open {
            dialog.close();
        }
    }

    /// The one place that sends `AcceptLocalFiles`, after a click on Upload.
    /// An error is not retried: the list is read again and the user told.
    fn upload(self: &Rc<Self>, review: &Review) {
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        if let Some(id) = self.refused_notice.take() {
            self.notify.remove_notification(id);
        }
        if let Some(id) = self.held_notices.borrow_mut().answered(&review.root) {
            self.notify.remove_notification(id);
        }
        self.accepting.borrow_mut().insert(review.root.clone());
        self.show_held();
        let owner = self.owner_generation.get();
        let this = self.clone();
        let (root, name) = (review.root.clone(), review.name.clone());
        conn.call(
            Some(BUS_NAME),
            OBJECT_PATH,
            IFACE,
            "AcceptLocalFiles",
            Some(&review.accept_args().to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            // It waits for a running sync, which may take long.
            i32::MAX,
            None::<&gio::Cancellable>,
            move |reply| {
                if this.owner_generation.get() != owner {
                    return;
                }
                this.accepting.borrow_mut().remove(&root);
                if let Err(error) = reply {
                    let changed = gio::DBusError::remote_error(&error)
                        .is_some_and(|name| name == HELD_CHANGED);
                    let body = if changed {
                        format!("The list of held files in {name} changed.")
                    } else {
                        format!("The held files in {name} could not be accepted.")
                    };
                    let id = this.post_review("Held Files Were Not Uploaded", &body, &root, None);
                    this.refused_notice.set(id);
                }
                this.show_held();
                this.read_held();
            },
        );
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

    /// Tell what was left unsynced in `root`, in place of what was last told
    /// of it. What was asked about that folder before no longer counts.
    fn tell_unsynced(self: &Rc<Self>, root: &str, files: i64) {
        let Some(notice) = unsynced_notice(root, files) else {
            return;
        };
        self.drop_removal(Path::new(root));
        let action = notice.removable.then_some("Remove Folder…");
        self.post_unsynced(root, &notice.title, &notice.body, action);
        // The account may be back already.
        self.read_folders();
    }

    /// A notification about the folder `root`, in place of the last one. With
    /// an `action`, that and activating it open the Remove Folder dialog.
    fn post_unsynced(self: &Rc<Self>, root: &str, title: &str, body: &str, action: Option<&str>) {
        let path = PathBuf::from(root);
        let old = self.unsynced_notices.borrow_mut().remove(&path);
        let live = old.filter(|id| self.notify.is_live(*id));
        // One the user dismissed may still be listed.
        if let (Some(old), None) = (old, live) {
            self.notify.remove_notification(old);
        }
        if let Some(id) = live {
            self.notify.drop_notification_actions(id);
        }
        let actions = action.map_or_else(Vec::new, |label| {
            vec![
                ("default".to_owned(), String::new()),
                (REMOVE_FOLDER.to_owned(), label.to_owned()),
            ]
        });
        let urgency = Urgency::Normal;
        let posted = self
            .notify
            .post_with_actions(TITLE, ICON, title, body, &actions, urgency, live);
        let Some(id) = posted else {
            return;
        };
        self.unsynced_notices.borrow_mut().insert(path, id);
        if actions.is_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        let root = root.to_owned();
        let open: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(this) = weak.upgrade() {
                this.ask_removal(&root);
            }
        });
        for action in ["default", REMOVE_FOLDER] {
            self.notify.on_notification_action(id, action, open.clone());
        }
        // Nothing else offers it, so it outlasts the banner.
        self.notify.keep_notification_actions(id);
    }

    /// Whether something told or asked about a gone account's folder stands.
    fn removal_pending(&self) -> bool {
        !self.unsynced_notices.borrow().is_empty()
            || !self.removals.borrow().is_empty()
            || self.removal_dialog.borrow().is_some()
    }

    /// The accounts of the listed `folders` are back, if they were gone.
    fn accounts_back(self: &Rc<Self>, folders: &[Folder]) {
        for folder in folders {
            self.drop_removal(&folder.root);
            let notice = self.unsynced_notices.borrow_mut().remove(&folder.root);
            if let Some(id) = notice {
                self.notify.remove_notification(id);
            }
        }
    }

    /// Forget what is being asked about the folder `root`.
    fn drop_removal(&self, root: &Path) {
        self.removals.borrow_mut().remove(root);
        let asked = self
            .removal_dialog
            .borrow()
            .as_ref()
            .is_some_and(|(asked, _)| asked == root);
        if asked {
            self.close_removal();
        }
    }

    fn close_removal(&self) {
        let open = self.removal_dialog.take();
        if let Some((_, dialog)) = open {
            dialog.close();
        }
    }

    /// Close the Remove Folder dialog for another dialog. It was not
    /// answered, and opening it used up the offer, so that is made again.
    fn set_removal_aside(self: &Rc<Self>) {
        let open = self.removal_dialog.take();
        let Some((root, dialog)) = open else {
            return;
        };
        dialog.close();
        let root = root.to_string_lossy();
        if let Some(notice) = unsynced_notice(&root, 0) {
            let action = Some("Remove Folder…");
            self.post_unsynced(&root, &notice.title, &notice.body, action);
        }
    }

    /// Call `method` about the folder `root`, unless a call about it is under
    /// way. It waits for the drive's running operation, which may take long.
    fn call_removal(
        self: &Rc<Self>,
        root: &str,
        method: &str,
        args: &glib::Variant,
        done: impl FnOnce(&Rc<Self>, Result<glib::Variant, glib::Error>) + 'static,
    ) {
        let path = PathBuf::from(root);
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        if self.removals.borrow().contains_key(&path) {
            return;
        }
        let number = bump(&self.removal_number);
        self.removals.borrow_mut().insert(path.clone(), number);
        let this = self.clone();
        conn.call(
            Some(BUS_NAME),
            OBJECT_PATH,
            IFACE,
            method,
            Some(args),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            i32::MAX,
            None::<&gio::Cancellable>,
            move |reply| {
                if this.removals.borrow().get(&path) != Some(&number) {
                    return;
                }
                this.removals.borrow_mut().remove(&path);
                done(&this, reply);
            },
        );
    }

    /// Read the unsynced files of the folder `root` and ask whether to remove
    /// it. Nothing is removed here.
    fn ask_removal(self: &Rc<Self>, root: &str) {
        // The action may be used in the date menu.
        self.notify.close_calendar();
        self.read_folders();
        let asked = root.to_owned();
        let args = (root,).to_variant();
        self.call_removal(root, "ListUnsynced", &args, move |this, reply| {
            let listed = reply.map(|reply| reply.get::<(Vec<String>,)>());
            let retry = match listed {
                Ok(Some((paths,))) => {
                    return this.show_removal(Removal { root: asked, paths });
                }
                Ok(None) => true,
                Err(error) => retry_may_work(gio::DBusError::remote_error(&error).as_deref()),
            };
            this.tell_refused(&asked, Failed::Listing { retry });
        });
    }

    fn show_removal(self: &Rc<Self>, removal: Removal) {
        self.close_dialog();
        self.set_removal_aside();
        let root = PathBuf::from(&removal.root);
        let weak = Rc::downgrade(self);
        let dialog = removal_dialog(&self.app, &removal.clone(), move |confirmed| {
            if let Some(this) = weak.upgrade() {
                this.close_removal();
                if confirmed {
                    this.remove_folder(&removal);
                }
            }
        });
        dialog.open();
        self.removal_dialog.replace(Some((root, dialog)));
    }

    /// The one place that sends `RemoveFolder`, after a click on Move to
    /// Trash. It is never retried by itself.
    fn remove_folder(self: &Rc<Self>, removal: &Removal) {
        let root = removal.root.clone();
        let args = removal.args().to_variant();
        self.call_removal(
            &removal.root,
            "RemoveFolder",
            &args,
            move |this, reply| match reply {
                Ok(_) => {
                    let path = PathBuf::from(&root);
                    let notice = this.unsynced_notices.borrow_mut().remove(&path);
                    if let Some(id) = notice {
                        this.notify.remove_notification(id);
                    }
                    this.drop_removal(&path);
                }
                Err(error) => {
                    let name = gio::DBusError::remote_error(&error);
                    let failed = if name.as_deref() == Some(UNSYNCED_CHANGED) {
                        Failed::Changed
                    } else {
                        let retry = retry_may_work(name.as_deref());
                        Failed::Removing { retry }
                    };
                    this.tell_refused(&root, failed);
                }
            },
        );
    }

    fn tell_refused(self: &Rc<Self>, root: &str, failed: Failed) {
        let told = refusal(&root_name(root), failed);
        self.post_unsynced(root, told.title, &told.body, told.action);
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
        self.show();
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
        self.show();
    }

    fn show(&self) {
        let (view, pause_label) = {
            let service = self.service.borrow();
            (service.view(), service.pause_label())
        };
        self.tile.show_state(view.checked, view.subtitle.as_deref());
        self.tile.present(view.visible);
        set_item_label(&self.pause, &self.pause_label, pause_label);
        self.tell_error();
    }

    fn show_folders(self: &Rc<Self>) {
        while let Some(child) = self.folder_items.first_child() {
            self.folder_items.remove(&child);
        }
        let folders = self.service.borrow().folders.clone();
        for folder in folders {
            let (button, label) = menu_item();
            set_item_label(&button, &label, &open_label(&folder));
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                open_folder(&folder.root);
                if let Some(this) = weak.upgrade() {
                    (this.close_panel)();
                }
            });
            self.folder_items.append(&button);
        }
    }

    /// Pause or resume. The tile keeps the service's last word until it
    /// confirms the change.
    fn clicked(self: &Rc<Self>) {
        self.show();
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

/// A question with a safe answer, which has the focus and is also given by
/// Escape and by closing, and one that acts.
struct Dialog {
    window: gtk::Window,
    fade: crate::transient::ModalFade,
    safe: gtk::Button,
}

/// What a [`Dialog`] shows. All of it is plain text.
struct Question<'a> {
    title: &'a str,
    texts: &'a [&'a str],
    /// The paths below a root, with the list's accessible name.
    list: Option<(&'a Path, &'a [String], &'a str)>,
    safe: &'a str,
    act: &'a str,
    destructive: bool,
}

impl Dialog {
    /// `answer` gets whether the acting button was chosen.
    fn new(app: &gtk::Application, question: &Question, answer: impl Fn(bool) + 'static) -> Self {
        let window = modal_window(app, question.title);
        let (card, content) = card();
        let text = |text: &str, class: &str| {
            let label = gtk::Label::new(Some(text));
            label.add_css_class(class);
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.set_max_width_chars(1);
            label.set_hexpand(true);
            label.set_justify(gtk::Justification::Center);
            content.append(&label);
        };
        text(question.title, "message-dialog-title");
        for body in question.texts {
            text(body, "message-dialog-description");
        }
        if let Some((root, paths, label)) = question.list {
            content.append(&path_list(root, paths, label));
        }

        let buttons = button_box();
        let safe = dialog_button(question.safe);
        let act = dialog_button(question.act);
        if question.destructive {
            act.add_css_class("destructive-action");
        }
        buttons.append(&safe);
        buttons.append(&act);
        card.append(&buttons);
        window.set_child(Some(&card));

        let answer = Rc::new(answer);
        for (button, acts) in [(&safe, false), (&act, true)] {
            let answer = answer.clone();
            button.connect_clicked(move |_| answer(acts));
        }
        let closed = answer.clone();
        window.connect_close_request(move |_| {
            closed(false);
            glib::Propagation::Stop
        });
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                answer(false);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        Self {
            fade: crate::transient::ModalFade::new(&window),
            window,
            safe,
        }
    }

    fn open(&self) {
        self.fade.present();
        self.safe.grab_focus();
    }

    fn close(&self) {
        close_window(&self.window, &self.fade);
    }
}

/// The held-files question for `files` files, with no service behind it.
#[cfg(test)]
pub fn held_preview(app: &gtk::Application, files: usize) -> Box<dyn std::any::Any> {
    let root = PathBuf::from("/home/alex/Cloud/Work");
    let paths = preview_paths(&root, files);
    let review = Review {
        name: "Alexandra’s Work Documents".to_owned(),
        root,
        paths,
    };
    let dialog = held_dialog(app, &review, |_| {});
    dialog.open();
    Box::new(dialog)
}

/// The Remove Folder question for `files` unsynced files, likewise.
#[cfg(test)]
pub fn removal_preview(app: &gtk::Application, files: usize) -> Box<dyn std::any::Any> {
    let root = PathBuf::from("/home/alex/Cloud/Alexandra’s Work Documents");
    let removal = Removal {
        paths: preview_paths(&root, files),
        root: root.to_string_lossy().into_owned(),
    };
    let dialog = removal_dialog(app, &removal, |_| {});
    dialog.open();
    Box::new(dialog)
}

#[cfg(test)]
fn preview_paths(root: &Path, files: usize) -> Vec<String> {
    let folder = root.join("Holiday photographs and family videos");
    (0..files)
        .map(|i| format!("{}/Picture {i}.jpg", folder.display()))
        .collect()
}

/// Asks whether to upload a drive's held files.
fn held_dialog(app: &gtk::Application, review: &Review, answer: impl Fn(bool) + 'static) -> Dialog {
    let question = Question {
        title: &format!("Upload Held Files to {}?", review.name),
        texts: &[
            "These files were in the folder before the service could tell whose they were, \
             so uploading sends them to this account.",
            "A file that differs from the online one is kept in both versions. Uploading \
             also releases files saved in this folder since the last sync.",
        ],
        list: Some((&review.root, &review.paths, "Held files")),
        safe: "Not Now",
        act: "Upload",
        destructive: false,
    };
    Dialog::new(app, &question, answer)
}

/// Asks whether to move the folder of a gone account to the Trash.
fn removal_dialog(
    app: &gtk::Application,
    removal: &Removal,
    answer: impl Fn(bool) + 'static,
) -> Dialog {
    let name = root_name(&removal.root);
    let whole = format!("The whole folder {name} moves to the Trash.");
    let unsynced = match removal.paths.len() {
        0 => "No file in it was found to be unsynced.",
        1 => "This file is not on the server:",
        _ => "These files are not on the server:",
    };
    let question = Question {
        title: &format!("Remove the Folder {name}?"),
        texts: &[&whole, unsynced],
        list: (!removal.paths.is_empty()).then_some((
            Path::new(&removal.root),
            &removal.paths,
            "Unsynced files",
        )),
        safe: "Cancel",
        act: "Move to Trash",
        destructive: true,
    };
    Dialog::new(app, &question, answer)
}

/// Every path, relative to `root`. A list view, as there may be thousands.
fn path_list(root: &Path, paths: &[String], name: &str) -> gtk::ScrolledWindow {
    let shown: Vec<String> = paths.iter().map(|path| shown_path(root, path)).collect();
    let model = gtk::StringList::new(&[]);
    model.splice(0, 0, &shown.iter().map(String::as_str).collect::<Vec<_>>());
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_max_width_chars(1);
        label.set_hexpand(true);
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&label));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let text = item.item().and_downcast::<gtk::StringObject>();
        let label = item.child().and_downcast::<gtk::Label>();
        if let (Some(text), Some(label)) = (text, label) {
            label.set_text(&text.string());
        }
    });
    let list = gtk::ListView::new(Some(gtk::NoSelection::new(Some(model))), Some(factory));
    list.update_property(&[gtk::accessible::Property::Label(name)]);
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(160)
        .child(&list)
        .build()
}

fn bump(generation: &Cell<u64>) -> u64 {
    generation.set(generation.get() + 1);
    generation.get()
}

/// Open a drive's root in the file manager.
fn open_folder(root: &Path) {
    let context = tuna_shell_host::apps::application_launch_context();
    gio::AppInfo::launch_default_for_uri_async(
        &file_uri(root),
        Some(&context),
        None::<&gio::Cancellable>,
        |opened| {
            if let Err(e) = opened {
                eprintln!("tuna-shell-gtk: could not open a cloud drive's folder: {e}");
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
                eprintln!("tuna-shell-gtk: could not show a cloud drive conflict");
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
}
