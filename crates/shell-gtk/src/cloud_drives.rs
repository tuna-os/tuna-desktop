//! The Cloud Drives toggle, a Tuna addition beyond GNOME 51 (#1978):
//! the overall state of the cloud drive service on the session bus
//! (`org.tuna.CloudDrive1`, docs/adr/0020-cloud-drive-service.md).
//!
//! The tile shows while the service owns its bus name, lists at least one
//! folder and has told its status. It is checked while syncing is not
//! paused, and a click sends the opposite with `SetPaused`. The menu does
//! the same and opens each drive's folder. The shell never starts the
//! service, so a session without one has no tile.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::services::{self, Tile};

const BUS_NAME: &str = "org.tuna.CloudDrive";
const OBJECT_PATH: &str = "/org/tuna/CloudDrive";
const IFACE: &str = "org.tuna.CloudDrive1";
/// Bound on every D-Bus round trip (ms), as in `services`.
const CALL_TIMEOUT_MS: i32 = 2000;

pub const TITLE: &str = "Cloud Drives";
/// Adwaita has no cloud icon; this is its folder on a network.
pub const ICON: &str = "folder-remote-symbolic";

const PAUSED: &str = "paused";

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

    /// The tile's subtitle; none for a state this shell does not know.
    fn subtitle(&self) -> Option<String> {
        let text = match (self.state.as_str(), self.files) {
            ("up-to-date", _) => "Up to date",
            ("syncing", 1) => "Syncing 1 file",
            ("syncing", files) => return Some(format!("Syncing {files} files")),
            (PAUSED, _) => "Paused",
            ("offline", _) => "Offline",
            ("error", _) => "Sync error",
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
                subtitle: status.subtitle(),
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

/// The `file:` URI of a drive's root, escaped by GIO.
fn folder_uri(root: &Path) -> String {
    gio::File::for_path(root).uri().to_string()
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
    /// the status, so an earlier reply cannot replace a later word.
    folders_generation: Cell<u64>,
    status_generation: Cell<u64>,
}

impl CloudDrives {
    /// The menu's items go into `section`. The tile starts hidden.
    pub fn new(tile: Tile, section: &gtk::Box, close_panel: impl Fn() + 'static) -> Rc<Self> {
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
        // The subscription lives as long as the shell.
        std::mem::forget(sub);
        let this = self.clone();
        services::watch_name(conn, BUS_NAME, move |owned| {
            // Another owner, or none: nothing the last one said holds.
            bump(&this.folders_generation);
            bump(&this.status_generation);
            this.service.replace(Service::default());
            this.show_folders();
            this.show();
            if owned {
                this.read_folders();
                this.read_status();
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
        let this = self.clone();
        self.call("ListFolders", None, "(a(ss))", move |reply| {
            if this.folders_generation.get() != generation {
                return;
            }
            let Some((listed,)) = reply.and_then(|v| v.get::<(Vec<(String, String)>,)>()) else {
                return;
            };
            let folders = folders(listed);
            // Unchanged items stay, and the keyboard focus with them.
            if this.service.borrow().folders != folders {
                this.service.borrow_mut().folders = folders;
                this.show_folders();
                this.show();
            }
        });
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

    fn show(&self) {
        let (view, pause_label) = {
            let service = self.service.borrow();
            (service.view(), service.pause_label())
        };
        self.tile.show_state(view.checked, view.subtitle.as_deref());
        self.tile.present(view.visible);
        set_item_label(&self.pause, &self.pause_label, pause_label);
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
            move |_| this.read_status(),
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
        &folder_uri(root),
        Some(&context),
        None::<&gio::Cancellable>,
        |opened| {
            if let Err(e) = opened {
                eprintln!("tuna-shell-gtk: could not open a cloud drive's folder: {e}");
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
            folder_uri(Path::new("/home/me/Work #1 100%?")),
            "file:///home/me/Work%20%231%20100%25%3F"
        );
        let folder = Folder {
            name: "<b>Work</b>".into(),
            root: "/home/me/Work".into(),
        };
        assert_eq!(open_label(&folder), "Open <b>Work</b>");
    }
}
