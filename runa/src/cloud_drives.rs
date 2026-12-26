//! What the cloud drives ask, and tell with a button that asks: whether files that were held back go
//! to the account, and whether the folder of an account that is gone goes to the Trash. The service,
//! the words and the rules are the GTK shell's ([`cloud_state`]). Nothing is uploaded or removed
//! without the user's yes to that very question.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use gio::prelude::*;
use tuna_shell_host::notifications::Urgency;

use crate::cloud_state::{
    BUS_NAME, CloudState, Failed, Folder, HELD_CHANGED, HeldNotices, HeldStep, ICON, IFACE,
    OBJECT_PATH, Question, Removal, Review, Service, TITLE, UNSYNCED_CHANGED, Ui, bump,
    held_notice, held_question, not_uploaded, refusal, removal_question, retry_may_work, root_name,
    unsynced_notice,
};
use crate::notify::NotifyUi;
use crate::session::{Cmd, Dialog, Files, Same};

const REVIEW: &str = "review";
const REMOVE_FOLDER: &str = "remove-folder";
const REMOVE_FOLDER_LABEL: &str = "Remove Folder…";

/// What is asked about: exactly what a yes sends.
#[derive(Clone, Debug, PartialEq)]
enum About {
    Held(Review),
    Gone(Removal),
}

impl About {
    fn root(&self) -> &Path {
        match self {
            Self::Held(review) => &review.root,
            Self::Gone(removal) => Path::new(&removal.root),
        }
    }
}

struct Asked {
    /// Another one for each question, so that an answer can't go to a later one.
    id: u64,
    about: About,
    dialog: Dialog,
    files: Files,
}

pub struct CloudDrives {
    pub state: Rc<CloudState>,
    /// Runs when there may be something else to show. It may come while this is in use.
    changed: Rc<dyn Fn()>,
    /// The one question on screen.
    asked: RefCell<Option<Asked>>,
    last: Cell<u64>,
    /// Nobody is asked while the session is locked.
    locked: Cell<bool>,
    held_generation: Cell<u64>,
    /// Goes up when the service's name changes hands.
    owner_generation: Cell<u64>,
    held_notices: RefCell<HeldNotices>,
    /// What was last told of the folder of a gone account. It outlives the drive and the service.
    unsynced_notices: RefCell<BTreeMap<PathBuf, u64>>,
    /// The call under way for each such folder. An answer to another one is dropped.
    removals: RefCell<BTreeMap<PathBuf, u64>>,
    removal_number: Cell<u64>,
    /// Tells that an upload did not work.
    refused_notice: Cell<Option<u64>>,
    /// The drives whose upload has no answer yet.
    accepting: RefCell<BTreeSet<PathBuf>>,
}

/// Hands on what the service says.
struct Following(Weak<CloudDrives>);

impl Following {
    fn tell(&self, f: impl FnOnce(&Rc<CloudDrives>)) {
        if let Some(this) = self.0.upgrade() {
            f(&this);
        }
    }
}

impl Ui for Following {
    fn show(&self, _: &Service, folders: bool) {
        self.tell(|this| {
            if folders {
                this.forget_unlisted();
            }
            (this.changed)();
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
            // A service that starts again has forgotten what can be removed.
            this.asked.take();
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
    pub fn new(notify: Rc<NotifyUi>, changed: Rc<dyn Fn()>) -> Rc<Self> {
        Rc::new_cyclic(|this: &Weak<Self>| Self {
            state: CloudState::new(notify, Following(this.clone())),
            changed,
            asked: RefCell::default(),
            last: Cell::default(),
            locked: Cell::default(),
            held_generation: Cell::default(),
            owner_generation: Cell::default(),
            held_notices: RefCell::default(),
            unsynced_notices: RefCell::default(),
            removals: RefCell::default(),
            removal_number: Cell::default(),
            refused_notice: Cell::default(),
            accepting: RefCell::default(),
        })
    }

    fn watch(self: &Rc<Self>, conn: &gio::DBusConnection) {
        let on = |signal, f: Box<dyn Fn(&gio::DBusSignalRef)>| {
            let sub = conn.subscribe_to_signal(
                Some(BUS_NAME),
                Some(IFACE),
                Some(signal),
                Some(OBJECT_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| f(&signal),
            );
            // It lives as long as the shell.
            std::mem::forget(sub);
        };
        let this = self.clone();
        // The folder may be new or gone: the held files are read after the folders.
        let held = move |_: &gio::DBusSignalRef| this.state.read_folders();
        on("HeldFilesChanged", Box::new(held));
        let this = self.clone();
        let counted = move |signal: &gio::DBusSignalRef| {
            if let Some((root, files)) = signal.parameters.get::<(String, i64)>() {
                this.tell_unsynced(&root, files);
            }
        };
        on("UnsyncedCounted", Box::new(counted));
    }

    // The files that are held.

    /// The drives that hold files, but those whose files are on their way.
    pub fn reviews(&self) -> Vec<Review> {
        let mut reviews = self.state.service.borrow().reviews();
        reviews.retain(|r| !self.accepting.borrow().contains(&r.root));
        reviews
    }

    /// Without an answer the last known list stays.
    fn read_held(self: &Rc<Self>) {
        let generation = bump(&self.held_generation);
        let folders = self.state.service.borrow().folders.clone();
        for folder in folders {
            let root = folder.root.to_string_lossy().into_owned();
            let this = self.clone();
            let args = (root,).to_variant();
            self.state
                .call("ListHeld", Some(&args), "(as)", move |reply| {
                    if this.held_generation.get() == generation
                        && let Some((paths,)) = reply.and_then(|v| v.get::<(Vec<String>,)>())
                    {
                        this.set_held(folder.root, paths);
                    }
                });
        }
    }

    fn set_held(self: &Rc<Self>, root: PathBuf, paths: Vec<String>) {
        {
            let mut service = self.state.service.borrow_mut();
            if !service.folders.iter().any(|folder| folder.root == root) {
                return;
            }
            match paths.is_empty() {
                true => service.held.remove(&root),
                false => service.held.insert(root, paths),
            };
        }
        self.show_held();
    }

    /// Forgets what is held for, and asked about, drives that are not listed any more.
    fn forget_unlisted(self: &Rc<Self>) {
        let roots: BTreeSet<PathBuf> = {
            let mut service = self.state.service.borrow_mut();
            let roots: BTreeSet<_> = service.folders.iter().map(|f| f.root.clone()).collect();
            service.held.retain(|root, _| roots.contains(root));
            roots
        };
        let gone =
            |asked: &mut Asked| matches!(&asked.about, About::Held(r) if !roots.contains(&r.root));
        self.asked.borrow_mut().take_if(gone);
        self.show_held();
    }

    fn show_held(self: &Rc<Self>) {
        let reviews = self.state.service.borrow().reviews();
        let steps = self.held_notices.borrow_mut().step(&reviews);
        let notify = &self.state.notify;
        for step in steps {
            match step {
                HeldStep::Withdraw(id) => notify.remove_notification(id),
                HeldStep::Post(review, replaces) => {
                    let live = self.replaced(replaces);
                    let (title, body) = held_notice(&review);
                    let id = self.post_review(&title, &body, &review.root, live);
                    self.held_notices.borrow_mut().posted(&review.root, id);
                }
            }
        }
        (self.changed)();
    }

    /// The notification that a new one takes the place of. One that was closed is taken away.
    fn replaced(&self, old: Option<u64>) -> Option<u64> {
        let notify = &self.state.notify;
        let live = old.filter(|id| notify.is_live(*id));
        if let (Some(old), None) = (old, live) {
            notify.remove_notification(old);
        }
        live
    }

    /// Both what is in `actions` and a click on all of it do `does`.
    fn post(
        &self,
        (title, body): (&str, &str),
        action: Option<(&str, &str)>,
        replaces: Option<u64>,
        does: Rc<dyn Fn()>,
    ) -> Option<u64> {
        let notify = &self.state.notify;
        if let Some(id) = replaces {
            notify.drop_notification_actions(id);
        }
        let actions: Vec<_> = action.map_or_else(Vec::new, |(key, label)| {
            [("default", ""), (key, label)]
                .map(|(key, label)| (key.to_owned(), label.to_owned()))
                .into()
        });
        let urgency = Urgency::Normal;
        let id = notify.post_with_actions(TITLE, ICON, title, body, &actions, urgency, replaces)?;
        for (key, _) in &actions {
            notify.on_notification_action(id, key, does.clone());
        }
        Some(id)
    }

    fn post_review(
        self: &Rc<Self>,
        title: &str,
        body: &str,
        root: &Path,
        replaces: Option<u64>,
    ) -> Option<u64> {
        let (weak, root) = (Rc::downgrade(self), root.to_owned());
        let open = move || {
            weak.upgrade().iter().for_each(|this| this.review(&root));
        };
        self.post(
            (title, body),
            Some((REVIEW, "Review")),
            replaces,
            Rc::new(open),
        )
    }

    /// Asks about the files that are held in `root` now.
    pub fn review(self: &Rc<Self>, root: &Path) {
        let review = self.reviews().into_iter().find(|r| r.root == root);
        if let Some(review) = review.filter(|_| !self.locked.get()) {
            self.ask(held_question(&review), About::Held(review));
        }
    }

    /// The one place that sends `AcceptLocalFiles`, for the files that the user saw. After an error
    /// the list is read again and the user told.
    fn upload(self: &Rc<Self>, review: Review) {
        let Some(conn) = self.state.conn.borrow().clone() else {
            return;
        };
        let notify = &self.state.notify;
        let told = self.held_notices.borrow_mut().answered(&review.root);
        for id in self.refused_notice.take().into_iter().chain(told) {
            notify.remove_notification(id);
        }
        self.accepting.borrow_mut().insert(review.root.clone());
        let owner = self.owner_generation.get();
        let this = self.clone();
        let args = review.accept_args().to_variant();
        let done = move |reply: Result<glib::Variant, glib::Error>| {
            if this.owner_generation.get() != owner {
                return;
            }
            this.accepting.borrow_mut().remove(&review.root);
            if let Err(error) = reply {
                let name = gio::DBusError::remote_error(&error);
                let changed = name.is_some_and(|name| name == HELD_CHANGED);
                let (title, body) = not_uploaded(&review.name, changed);
                let id = this.post_review(title, &body, &review.root, None);
                this.refused_notice.set(id);
            }
            this.show_held();
            this.read_held();
        };
        conn.call(
            Some(BUS_NAME),
            OBJECT_PATH,
            IFACE,
            "AcceptLocalFiles",
            Some(&args),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            // It waits for a sync under way, which may take long.
            i32::MAX,
            None::<&gio::Cancellable>,
            done,
        );
    }

    // The folder of an account that is gone.

    /// Tells what was left unsynced in `root`. What was asked about it before no longer counts.
    fn tell_unsynced(self: &Rc<Self>, root: &str, files: i64) {
        let Some(notice) = unsynced_notice(root, files) else {
            return;
        };
        self.drop_removal(Path::new(root));
        let action = notice.removable.then_some(REMOVE_FOLDER_LABEL);
        self.post_unsynced(root, &notice.title, &notice.body, action);
        // The account may be back already.
        self.state.read_folders();
    }

    /// In place of what was last told of this folder. With an `action`, that asks about it.
    fn post_unsynced(self: &Rc<Self>, root: &str, title: &str, body: &str, action: Option<&str>) {
        let path = PathBuf::from(root);
        let old = self.unsynced_notices.borrow_mut().remove(&path);
        let live = self.replaced(old);
        let (weak, root) = (Rc::downgrade(self), root.to_owned());
        let open = move || {
            let this = weak.upgrade();
            this.iter().for_each(|this| this.ask_removal(&root));
        };
        let action = action.map(|label| (REMOVE_FOLDER, label));
        if let Some(id) = self.post((title, body), action, live, Rc::new(open)) {
            self.unsynced_notices.borrow_mut().insert(path, id);
        }
    }

    /// Whether something was told or asked about such a folder.
    fn removal_pending(&self) -> bool {
        let asked = self.asked.borrow();
        !self.unsynced_notices.borrow().is_empty()
            || !self.removals.borrow().is_empty()
            || matches!(asked.as_ref().map(|a| &a.about), Some(About::Gone(_)))
    }

    /// The accounts of these folders are there again, if they were gone.
    fn accounts_back(&self, folders: &[Folder]) {
        for folder in folders {
            self.drop_removal(&folder.root);
            let notice = self.unsynced_notices.borrow_mut().remove(&folder.root);
            notice
                .iter()
                .for_each(|id| self.state.notify.remove_notification(*id));
        }
    }

    /// Forgets what is being asked about this folder.
    fn drop_removal(&self, root: &Path) {
        self.removals.borrow_mut().remove(root);
        let this = |a: &mut Asked| matches!(a.about, About::Gone(_)) && a.about.root() == root;
        if self.asked.borrow_mut().take_if(this).is_some() {
            (self.changed)();
        }
    }

    /// Calls `method` about this folder, unless a call about it is under way.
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
            // It waits for the drive, which may take long.
            i32::MAX,
            None::<&gio::Cancellable>,
            move |reply| {
                if this.removals.borrow().get(&path) == Some(&number) {
                    this.removals.borrow_mut().remove(&path);
                    done(&this, reply);
                }
            },
        );
    }

    /// Reads the unsynced files of this folder and asks whether it is to go. Nothing is removed.
    fn ask_removal(self: &Rc<Self>, root: &str) {
        self.state.read_folders();
        let asked = root.to_owned();
        let args = (root,).to_variant();
        self.call_removal(root, "ListUnsynced", &args, move |this, reply| {
            let retry = match reply.map(|reply| reply.get::<(Vec<String>,)>()) {
                Ok(Some((paths,))) => return this.show_removal(Removal { root: asked, paths }),
                Ok(None) => true,
                Err(error) => retry_may_work(gio::DBusError::remote_error(&error).as_deref()),
            };
            this.tell_refused(&asked, Failed::Listing { retry });
        });
    }

    fn show_removal(self: &Rc<Self>, removal: Removal) {
        match self.locked.get() {
            true => self.offer_again(&removal.root),
            false => self.ask(removal_question(&removal), About::Gone(removal)),
        }
    }

    /// Asking used up the notification that offers it.
    fn offer_again(self: &Rc<Self>, root: &str) {
        if let Some(notice) = unsynced_notice(root, 0) {
            self.post_unsynced(root, &notice.title, &notice.body, Some(REMOVE_FOLDER_LABEL));
        }
    }

    /// The one place that sends `RemoveFolder`, with the files that the user saw.
    fn remove_folder(self: &Rc<Self>, removal: Removal) {
        let args = removal.args().to_variant();
        let root = removal.root.clone();
        self.call_removal(&removal.root, "RemoveFolder", &args, move |this, reply| {
            let Err(error) = reply else {
                let path = PathBuf::from(&root);
                let notice = this.unsynced_notices.borrow_mut().remove(&path);
                notice
                    .iter()
                    .for_each(|id| this.state.notify.remove_notification(*id));
                return this.drop_removal(&path);
            };
            let name = gio::DBusError::remote_error(&error);
            let failed = match name.as_deref() == Some(UNSYNCED_CHANGED) {
                true => Failed::Changed,
                false => Failed::Removing {
                    retry: retry_may_work(name.as_deref()),
                },
            };
            this.tell_refused(&root, failed);
        });
    }

    fn tell_refused(self: &Rc<Self>, root: &str, failed: Failed) {
        let told = refusal(&root_name(root), failed);
        self.post_unsynced(root, told.title, &told.body, told.action);
    }

    // The question.

    fn ask(self: &Rc<Self>, question: Question, about: About) {
        self.set_aside();
        let id = bump(&self.last);
        let no = Cmd::CloudAnswer(id, false);
        let yes = Cmd::CloudAnswer(id, true);
        let dialog = Dialog {
            title: question.title,
            body: question.texts.join("\n\n"),
            busy: Vec::new(),
            buttons: vec![(question.safe, no.clone()), (question.act, yes)],
            default: 0,
            cancel: no,
        };
        let (label, names) = question.list.unwrap_or_default();
        let files = Files {
            label,
            names: Same::new(names),
            destructive: question.destructive,
        };
        let asked = Asked {
            id,
            about,
            dialog,
            files,
        };
        self.asked.replace(Some(asked));
        (self.changed)();
    }

    /// Takes the question away without an answer.
    fn set_aside(self: &Rc<Self>) {
        let asked = self.asked.take();
        if let Some(About::Gone(removal)) = asked.map(|a| a.about) {
            self.offer_again(&removal.root);
        }
    }

    /// The session is locked: nobody is asked.
    pub fn set_locked(self: &Rc<Self>, locked: bool) {
        self.locked.set(locked);
        if locked {
            self.set_aside();
        }
    }

    /// The question, and the files that it is about.
    pub fn dialog(&self) -> Option<(Dialog, Files)> {
        let asked = self.asked.borrow();
        asked.as_ref().map(|a| (a.dialog.clone(), a.files.clone()))
    }

    /// An answer to a question that is gone does nothing.
    pub fn answer(self: &Rc<Self>, id: u64, yes: bool) {
        let asked = self.asked.borrow_mut().take_if(|a| a.id == id);
        match asked.map(|a| a.about) {
            Some(About::Held(review)) if yes => self.upload(review),
            Some(About::Gone(removal)) if yes => self.remove_folder(removal),
            _ => {}
        }
        (self.changed)();
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::{Arc, Mutex};

    use tuna_shell_host::notifications::NotificationCenter;

    use super::*;

    type Center = Arc<Mutex<NotificationCenter>>;

    fn drives() -> (Rc<CloudDrives>, Center) {
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let notify = NotifyUi::new(center.clone(), || {});
        let drives = CloudDrives::new(notify, Rc::new(|| {}));
        let folder = |name: &str| Folder {
            name: name.into(),
            root: PathBuf::from("/home/me").join(name),
        };
        drives.state.service.borrow_mut().folders = vec![folder("Work"), folder("Home")];
        (drives, center)
    }

    fn hold(drives: &Rc<CloudDrives>, name: &str, files: &[&str]) {
        let root = PathBuf::from("/home/me").join(name);
        let path = |f: &&str| root.join(f).to_string_lossy().into_owned();
        drives.set_held(root.clone(), files.iter().map(path).collect());
    }

    fn told(center: &Center) -> Vec<String> {
        let center = center.lock().unwrap();
        center
            .history()
            .iter()
            .map(|n| n.summary().to_owned())
            .collect()
    }

    pub fn question() -> (Dialog, Files) {
        let (drives, _) = drives();
        drives.show_removal(Removal {
            root: "/home/me/Old".into(),
            paths: vec!["/home/me/Old/a.txt".into(), "/home/me/Old/b/c.txt".into()],
        });
        drives.dialog().unwrap()
    }

    fn cancel(drives: &CloudDrives) -> Cmd {
        drives.dialog().unwrap().0.cancel
    }

    #[test]
    fn held_files_are_told_of_and_asked_about() {
        let (drives, center) = drives();
        hold(&drives, "Work", &["a.txt", "b/c.txt"]);
        assert_eq!(told(&center), ["2 Files in Work Are Held"]);
        drives.review(Path::new("/home/me/Work"));
        let (dialog, files) = drives.dialog().unwrap();
        assert_eq!(dialog.title, "Upload Held Files to Work?");
        // Enter and Escape are for the one that sends nothing.
        assert_eq!((dialog.buttons[0].0, dialog.default), ("Not Now", 0));
        assert_eq!(dialog.cancel, dialog.buttons[0].1);
        assert_eq!(*files.names, ["a.txt", "b/c.txt"]);
        assert!(!files.destructive);
        drives.answer(1, false);
        assert!(drives.dialog().is_none());
        assert_eq!(drives.reviews().len(), 1, "it can be asked again");
        // Nothing held, or no such drive: nothing to ask.
        drives.review(Path::new("/home/me/Home"));
        assert!(drives.dialog().is_none());
    }

    #[test]
    fn an_answer_is_for_its_own_question() {
        let (drives, _) = drives();
        hold(&drives, "Work", &["a.txt"]);
        hold(&drives, "Home", &["b.txt"]);
        drives.review(Path::new("/home/me/Work"));
        drives.review(Path::new("/home/me/Home"));
        assert_eq!(cancel(&drives), Cmd::CloudAnswer(2, false));
        // A press meant for the first one.
        drives.answer(1, true);
        assert_eq!(cancel(&drives), Cmd::CloudAnswer(2, false));
        // What was asked stays what is sent, whatever is held by then.
        hold(&drives, "Home", &["b.txt", "new.txt"]);
        assert_eq!(*drives.dialog().unwrap().1.names, ["b.txt"]);
        // The drive goes, and its question with it.
        drives.state.service.borrow_mut().folders.pop();
        drives.forget_unlisted();
        assert!(drives.dialog().is_none());
    }

    #[test]
    fn a_gone_accounts_folder_is_told_of_until_it_is_back() {
        let (drives, center) = drives();
        drives.tell_unsynced("/home/me/Old", 3);
        assert_eq!(told(&center), ["3 Files in Old Are Not Synced"]);
        let actions = |center: &Center| center.lock().unwrap().history()[0].actions().len();
        assert_eq!(actions(&center), 2);
        // One that can't be checked can't be removed, and takes the place of the first.
        drives.tell_unsynced("/home/me/Old", -1);
        assert_eq!(told(&center), ["Could Not Check Old for Unsynced Files"]);
        assert_eq!(actions(&center), 0);
        assert!(drives.removal_pending());
        drives.accounts_back(&[Folder {
            name: "Old".into(),
            root: "/home/me/Old".into(),
        }]);
        assert!(told(&center).is_empty());
        assert!(!drives.removal_pending());
    }

    #[test]
    fn nobody_is_asked_while_the_session_is_locked() {
        let (drives, center) = drives();
        hold(&drives, "Work", &["a.txt"]);
        let old = || Removal {
            root: "/home/me/Old".into(),
            paths: Vec::new(),
        };
        drives.show_removal(old());
        assert!(drives.dialog().unwrap().1.names.is_empty());
        drives.set_locked(true);
        assert!(drives.dialog().is_none());
        // It is offered again, as its notification was used up.
        let offers = |center: &Center| {
            let told = told(center);
            told.iter().filter(|t| t.starts_with("Old Is")).count()
        };
        assert_eq!(offers(&center), 1);
        // The service answers only now.
        drives.show_removal(old());
        drives.review(Path::new("/home/me/Work"));
        assert!(drives.dialog().is_none());
        assert_eq!(offers(&center), 1);
        drives.set_locked(false);
        assert!(drives.dialog().is_none());
        drives.show_removal(old());
        assert!(drives.dialog().is_some());
    }

    #[test]
    fn another_question_offers_the_removal_again() {
        let (drives, center) = drives();
        hold(&drives, "Work", &["a.txt"]);
        drives.show_removal(Removal {
            root: "/home/me/Old".into(),
            paths: Vec::new(),
        });
        drives.review(Path::new("/home/me/Work"));
        assert!(told(&center).contains(&"Old Is No Longer Connected".to_owned()));
        let title = drives.dialog().unwrap().0.title;
        assert_eq!(title, "Upload Held Files to Work?");
    }
}
