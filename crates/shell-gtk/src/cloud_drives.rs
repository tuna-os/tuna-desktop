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

use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk4 as gtk;

pub use crate::cloud_state::{ICON, TITLE};
use crate::cloud_state::{open_folder, open_label, CloudState, Folder, Service};
use crate::notify::NotifyUi;
use crate::services::Tile;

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
    state: Rc<CloudState>,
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
        let this = Rc::new_cyclic(|this: &Weak<Self>| {
            let this = this.clone();
            let state = CloudState::new(notify, move |service, folders| {
                if let Some(this) = this.upgrade() {
                    if folders {
                        this.show_folders(&service.folders);
                    }
                    this.show(service);
                }
            });
            Self {
                tile,
                pause,
                pause_label,
                folder_items,
                close_panel: Box::new(close_panel),
                state,
            }
        });
        let state = this.state.clone();
        this.tile.on_user_toggle(move |_| state.clicked());
        let state = this.state.clone();
        this.pause.connect_clicked(move |_| state.clicked());
        this
    }

    pub fn attach(&self) {
        self.state.attach();
    }

    pub fn read_folders(&self) {
        self.state.read_folders();
    }

    fn show(&self, service: &Service) {
        let view = service.view();
        self.tile.show_state(view.checked, view.subtitle.as_deref());
        self.tile.present(view.visible);
        set_item_label(&self.pause, &self.pause_label, service.pause_label());
    }

    fn show_folders(self: &Rc<Self>, folders: &[Folder]) {
        while let Some(child) = self.folder_items.first_child() {
            self.folder_items.remove(&child);
        }
        for folder in folders {
            let (button, label) = menu_item();
            set_item_label(&button, &label, &open_label(folder));
            let (weak, root) = (Rc::downgrade(self), folder.root.clone());
            button.connect_clicked(move |_| {
                open_folder(&root);
                if let Some(this) = weak.upgrade() {
                    (this.close_panel)();
                }
            });
            self.folder_items.append(&button);
        }
    }
}
