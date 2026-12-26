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
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;
use tuna_shell_host::notifications::Urgency;

use crate::cloud_state::{
    bump, open_folder, open_label, refusal, retry_may_work, review_label, root_name, shown_path,
    unsynced_notice, CloudState, Failed, Folder, HeldNotices, HeldStep, Removal, Review, Service,
    Ui, BUS_NAME, IFACE, OBJECT_PATH,
};
pub use crate::cloud_state::{ICON, TITLE};
use crate::mount_operation::{button_box, card, close_window, dialog_button, modal_window};
use crate::notify::NotifyUi;
use crate::services::Tile;

const REVIEW: &str = "review";
const HELD_CHANGED: &str = "org.tuna.CloudDrive.Error.HeldChanged";
const REMOVE_FOLDER: &str = "remove-folder";
const UNSYNCED_CHANGED: &str = "org.tuna.CloudDrive.Error.UnsyncedChanged";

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

/// The Cloud Drives tile, its menu and its dialogs, following the service.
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
    state: Rc<CloudState>,
    held_generation: Cell<u64>,
    /// Bumped when the service's name changes hands.
    owner_generation: Cell<u64>,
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

/// Hands the service's news on to the tile.
struct Following(Weak<CloudDrives>);

impl Following {
    fn tell(&self, f: impl FnOnce(&Rc<CloudDrives>)) {
        if let Some(this) = self.0.upgrade() {
            f(&this);
        }
    }
}

impl Ui for Following {
    fn show(&self, service: &Service, folders: bool) {
        self.tell(|this| {
            if folders {
                this.show_folders(&service.folders);
                this.forget_unlisted();
            }
            this.show(service);
        });
    }

    fn attached(&self, conn: &gio::DBusConnection) {
        self.tell(|this| this.watch(conn));
    }

    fn left(&self) {
        self.tell(|this| {
            bump(&this.held_generation);
            bump(&this.owner_generation);
            this.accepting.borrow_mut().clear();
            this.close_dialog();
            // A restarted service has forgotten what can be removed.
            this.close_removal();
            this.removals.borrow_mut().clear();
            if let Some(id) = this.refused_notice.take() {
                this.state.notify.remove_notification(id);
            }
        });
    }

    fn awaits_account(&self) -> bool {
        self.0.upgrade().is_some_and(|this| this.removal_pending())
    }

    fn listed(&self, folders: &[Folder]) {
        self.tell(|this| this.accounts_back(folders));
    }

    fn follow_up(&self) {
        self.tell(|this| this.read_held());
    }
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
        let this = Rc::new_cyclic(|this: &Weak<Self>| {
            let state = CloudState::new(notify, Following(this.clone()));
            Self {
                tile,
                pause,
                pause_label,
                folder_items,
                held_items,
                held_listed: RefCell::default(),
                app: app.clone(),
                close_panel: Box::new(close_panel),
                state,
                held_generation: Cell::new(0),
                owner_generation: Cell::new(0),
                held_notices: RefCell::default(),
                unsynced_notices: RefCell::default(),
                removals: RefCell::default(),
                removal_number: Cell::new(0),
                removal_dialog: RefCell::default(),
                refused_notice: Cell::new(None),
                accepting: RefCell::default(),
                dialog: RefCell::default(),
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

    /// The signals that only the dialogs follow.
    fn watch(self: &Rc<Self>, conn: &gio::DBusConnection) {
        let this = self.clone();
        let sub = conn.subscribe_to_signal(
            Some(BUS_NAME),
            Some(IFACE),
            Some("HeldFilesChanged"),
            Some(OBJECT_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            // The folder may be new or gone: the reply reads the held files.
            move |_| this.state.read_folders(),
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

    /// Read the held files of each listed drive. Without an answer the last
    /// known list stays.
    fn read_held(self: &Rc<Self>) {
        let generation = bump(&self.held_generation);
        let folders = self.state.service.borrow().folders.clone();
        for folder in folders {
            let root = folder.root.to_string_lossy().into_owned();
            let this = self.clone();
            self.state.call(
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
            let mut service = self.state.service.borrow_mut();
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
            let service = self.state.service.borrow();
            service.folders.iter().map(|f| f.root.clone()).collect()
        };
        self.state
            .service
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
        let reviews = self.state.service.borrow().reviews();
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
                HeldStep::Withdraw(id) => self.state.notify.remove_notification(id),
                HeldStep::Post(review, replaces) => {
                    let live = replaces.filter(|id| self.state.notify.is_live(*id));
                    // One the user dismissed or used may still be listed.
                    if let (Some(old), None) = (replaces, live) {
                        self.state.notify.remove_notification(old);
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
        let id = self.state.notify.post_with_actions(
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
            self.state
                .notify
                .on_notification_action(id, action, open.clone());
        }
        Some(id)
    }

    /// Ask about the files held in `root` now.
    fn review(self: &Rc<Self>, root: &Path) {
        if self.accepting.borrow().contains(root) {
            return;
        }
        let reviews = self.state.service.borrow().reviews();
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
        let Some(conn) = self.state.conn.borrow().clone() else {
            return;
        };
        if let Some(id) = self.refused_notice.take() {
            self.state.notify.remove_notification(id);
        }
        if let Some(id) = self.held_notices.borrow_mut().answered(&review.root) {
            self.state.notify.remove_notification(id);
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
        self.state.read_folders();
    }

    /// A notification about the folder `root`, in place of the last one. With
    /// an `action`, that and activating it open the Remove Folder dialog.
    fn post_unsynced(self: &Rc<Self>, root: &str, title: &str, body: &str, action: Option<&str>) {
        let path = PathBuf::from(root);
        let old = self.unsynced_notices.borrow_mut().remove(&path);
        let live = old.filter(|id| self.state.notify.is_live(*id));
        // One the user dismissed may still be listed.
        if let (Some(old), None) = (old, live) {
            self.state.notify.remove_notification(old);
        }
        if let Some(id) = live {
            self.state.notify.drop_notification_actions(id);
        }
        let actions = action.map_or_else(Vec::new, |label| {
            vec![
                ("default".to_owned(), String::new()),
                (REMOVE_FOLDER.to_owned(), label.to_owned()),
            ]
        });
        let urgency = Urgency::Normal;
        let posted = self
            .state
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
            self.state
                .notify
                .on_notification_action(id, action, open.clone());
        }
        // Nothing else offers it, so it outlasts the banner.
        self.state.notify.keep_notification_actions(id);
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
                self.state.notify.remove_notification(id);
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
        let Some(conn) = self.state.conn.borrow().clone() else {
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
        self.state.notify.close_calendar();
        self.state.read_folders();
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
                        this.state.notify.remove_notification(id);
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
