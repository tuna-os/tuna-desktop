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
//! It also posts two notifications: one for the conflicts the service
//! signals, whose Show Conflict selects both versions in the file manager,
//! and one for each time syncing starts to fail.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;
use tuna_shell_host::notifications::Urgency;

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
    /// A read of the folders is under way.
    reading_folders: Cell<bool>,
    notify: Rc<NotifyUi>,
    /// Conflicts signalled, as sent, until the folders are read again.
    signalled: RefCell<Vec<(String, String)>>,
    conflicts: RefCell<Conflicts>,
    conflict_notice: Cell<Option<u64>>,
    error: RefCell<ErrorEpisode>,
    error_notice: Cell<Option<u64>>,
}

impl CloudDrives {
    /// The menu's items go into `section`. The tile starts hidden.
    pub fn new(
        tile: Tile,
        section: &gtk::Box,
        notify: Rc<NotifyUi>,
        close_panel: impl Fn() + 'static,
    ) -> Rc<Self> {
        tile.present(false);
        let (pause, pause_label) = menu_item();
        section.append(&pause);
        let folder_items = gtk::Box::new(gtk::Orientation::Vertical, 0);
        section.append(&folder_items);
        let this = Rc::new(Self {
            tile,
            pause,
            pause_label,
            folder_items,
            close_panel: Box::new(close_panel),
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
                // is noticed by the status it brings.
                if this.service.borrow().folders.is_empty() {
                    this.read_folders();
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
        services::watch_name(conn, BUS_NAME, move |owned| {
            // Another owner, or none: nothing the last one said holds.
            bump(&this.folders_generation);
            bump(&this.status_generation);
            bump(&this.reason_generation);
            this.reading_folders.set(false);
            this.signalled.borrow_mut().clear();
            this.service.replace(Service::default());
            this.show_folders();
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
                // Unchanged items stay, and the keyboard focus with them.
                if this.service.borrow().folders != folders {
                    this.service.borrow_mut().folders = folders;
                    this.show_folders();
                    this.show();
                }
            }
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
}
