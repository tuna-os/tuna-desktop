//! Finishing the set up of a Matrix account: the recovery key, so that `tuna-identityd` verifies
//! this computer and backs up the identity key, and then, only if the person chooses it,
//! publishing that key.
//!
//! It shows by itself when an account is there and not set up, until it is skipped once for that
//! account, and again when `org.tuna.Shell.MatrixSetup1.Open` asks for it. It is drawn by
//! [`crate::prompt`], so the recovery key is typed into a masked field that is emptied when it is
//! sent. It goes to the installed, root-owned `tuna-identityd` and nowhere else.
//!
//! It is the least urgent question there is: every other dialog shows before it. What is on the
//! screen is about one account, and goes when `tuna-identityd` is bound to another.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gio::prelude::*;
use zeroize::Zeroizing;

use crate::bus_names::own_name;
use crate::secret::Typed;
use crate::session::{Needs, Prompt, PromptField};
use crate::words::{fill, later, tr};

pub const BUS_NAME: &str = "org.tuna.Shell.MatrixSetup";
pub const OBJECT_PATH: &str = "/org/tuna/Shell/MatrixSetup";
const XML: &str = r#"<node><interface name="org.tuna.Shell.MatrixSetup1">
  <method name="Open"/>
</interface></node>"#;

const IDENTITY: &str = "org.tunaos.Identity1";
const IDENTITY_PATH: &str = "/org/tunaos/Identity1";
const ERROR: &str = "org.tunaos.Identity1.Error.";
const GOA: &str = "org.gnome.OnlineAccounts";
const GOA_PATH: &str = "/org/gnome/OnlineAccounts";
const GOA_MATRIX: &str = "org.gnome.OnlineAccounts.Matrix";
const DBUS: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
/// Opening secret storage and signing take a while on a slow server.
const RECOVERY_TIMEOUT: i32 = 180_000;
const TIMEOUT: i32 = 60_000;

/// The one button of [`Screen::NoAccount`], and the safe one of the others.
const LEAVE: i32 = 0;
const DO_IT: i32 = 1;

/// The account as `tuna-identityd` has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub user_id: String,
    /// Cross-signed and backed up.
    pub set_up: bool,
    pub published: bool,
    /// There is a key here to publish.
    pub has_key: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    NoAccount,
    Account(Account),
    /// No answer that says anything: nothing is asked.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    NoAccount,
    /// The account can't be read.
    Unavailable,
    Key(Account),
    Publish(Account),
    Published(Account),
}

impl Screen {
    /// The account it is about.
    fn user_id(&self) -> Option<&str> {
        match self {
            Self::NoAccount | Self::Unavailable => None,
            Self::Key(a) | Self::Publish(a) | Self::Published(a) => Some(&a.user_id),
        }
    }
}

/// What to show for what is there. `asked` is that the person opened it.
pub fn screen_for(read: &Read, asked: bool, dismissed: impl Fn(&str) -> bool) -> Option<Screen> {
    match read {
        Read::NoAccount => asked.then_some(Screen::NoAccount),
        Read::Unknown => asked.then_some(Screen::Unavailable),
        Read::Account(a) if !a.set_up => {
            (asked || !dismissed(&a.user_id)).then(|| Screen::Key(a.clone()))
        }
        Read::Account(_) if !asked => None,
        Read::Account(a) if a.published => Some(Screen::Published(a.clone())),
        Read::Account(a) => Some(Screen::Publish(a.clone())),
    }
}

/// What a `WhoAmI` reply says.
pub fn account_from(reply: &glib::Variant) -> Read {
    let Some(dict) = reply.try_child_value(0) else {
        return Read::Unknown;
    };
    let dict = glib::VariantDict::new(Some(&dict));
    let flag = |key| dict.lookup::<bool>(key).ok().flatten();
    let user_id = dict.lookup::<String>("user-id").ok().flatten();
    let (Some(user_id), Some(cross), Some(backed), Some(published), Some(valid)) = (
        user_id,
        flag("cross-signed"),
        flag("backed-up"),
        flag("published"),
        flag("credentials-valid"),
    ) else {
        return Read::Unknown;
    };
    // Without a sign-in nothing here would work, and `false` only means "not known".
    if !valid {
        return Read::Unknown;
    }
    Read::Account(Account {
        user_id,
        set_up: cross && backed,
        published,
        has_key: true,
    })
}

/// Whose backed-up key `tuna-identityd`'s `RestoreNeeded` is about: the bound account, which it
/// names at the start of the message, if that is one of `accounts`.
pub fn restore_user(message: &str, accounts: &[String]) -> Option<String> {
    let (user_id, _) = message.split_once("'s p2panda identity")?;
    accounts.iter().find(|a| *a == user_id).cloned()
}

/// Why `UseRecoveryKey` failed, in words for the person. `name` is the D-Bus error's.
pub fn recovery_error(name: &str) -> &'static str {
    match name.strip_prefix(ERROR) {
        Some("BadRecoveryKey") => later("That recovery key didn’t work. Check it and try again."),
        Some("NoSecretStorage") => later(
            "This account has no recovery key yet. Set one up in your Matrix app, then try again.",
        ),
        Some("Conflict") => {
            later("The account’s backup holds another identity key, so nothing was changed.")
        }
        _ => later("That didn’t work. Check your connection and try again."),
    }
}

fn prompt(screen: &Screen) -> Prompt {
    let choices = |action: Option<&str>, leave: &str| {
        let leave = (LEAVE, tr(leave));
        let action = action.map(|a| (DO_IT, tr(a)));
        std::iter::once(leave).chain(action).collect()
    };
    let prompt = Prompt {
        open: true,
        ..Default::default()
    };
    match screen {
        Screen::Key(a) => Prompt {
            title: tr("Finish Setting Up Matrix"),
            body: fill(
                later(
                    "Enter the recovery key for %s to verify this computer and back up your identity key. The recovery key is not saved.",
                ),
                &[&a.user_id],
            ),
            fields: vec![PromptField {
                label: tr("Recovery Key"),
                needs: Needs::Something,
                ..Default::default()
            }],
            // The room for it is there from the start.
            error: Some(String::new()),
            cancel: tr("Skip"),
            ok: tr("Continue"),
            ..prompt
        },
        Screen::Publish(a) => Prompt {
            title: tr("Publish Your Identity Key?"),
            body: fill(
                later(
                    "Publishing adds your identity key, and the keys of apps you allowed to add one, to your public Matrix profile. Anyone can see that they are linked to %s, and which apps you use.",
                ),
                &[&a.user_id],
            ),
            choosing: true,
            choices: choices(Some("Publish"), "Not Now"),
            cancel: tr("Not Now"),
            ..prompt
        },
        Screen::Published(a) => Prompt {
            title: tr("Matrix Is Set Up"),
            body: fill(
                later(
                    "Your identity key, and the keys of apps you allowed to add one, are publicly linked to %s. Anyone can see which apps those are.",
                ),
                &[&a.user_id],
            ),
            choosing: true,
            choices: choices(Some("Stop Publishing"), "Close"),
            cancel: tr("Close"),
            ..prompt
        },
        Screen::Unavailable => Prompt {
            title: tr("Can’t Check Your Matrix Account"),
            body: tr("Sign in to it again in Settings, under Online Accounts, or try again later."),
            choosing: true,
            choices: choices(None, "Close"),
            cancel: tr("Close"),
            ..prompt
        },
        Screen::NoAccount => Prompt {
            title: tr("No Matrix Account"),
            body: tr("Add a Matrix account in Settings, under Online Accounts, first."),
            choosing: true,
            choices: choices(None, "Close"),
            cancel: tr("Close"),
            ..prompt
        },
    }
}

/// Where the question is shown.
pub trait Board {
    /// A new question, in the place of the one before.
    fn put(&self, prompt: Prompt);
    fn edit(&self, change: &dyn Fn(&mut Prompt));
    fn close(&self);
}

/// While the recovery key is being tried.
fn checking(prompt: &mut Prompt) {
    prompt.open = false;
    prompt.error = Some(String::new());
    prompt.info = Some(tr("Checking…"));
}

/// The accounts whose set up was skipped or finished: it does not come back by itself for them.
pub struct Dismissed(Option<PathBuf>);

impl Dismissed {
    pub fn in_state() -> Self {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")));
        Self(state.map(|s| s.join("tuna").join("runa-matrix-setup")))
    }

    fn contains(&self, user_id: &str) -> bool {
        let text = self
            .0
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok());
        text.is_some_and(|t| t.lines().any(|line| line == user_id))
    }

    fn add(&self, user_id: &str) {
        let Some(file) = &self.0 else { return };
        if self.contains(user_id) {
            return;
        }
        let mut text = std::fs::read_to_string(file).unwrap_or_default();
        text.push_str(user_id);
        text.push('\n');
        let made = file.parent().map_or(Ok(()), std::fs::create_dir_all);
        if let Err(e) = made.and_then(|()| std::fs::write(file, text)) {
            eprintln!("runa-tuna: the Matrix set up stays offered: {e}");
        }
    }
}

pub struct Setup {
    board: Box<dyn Board>,
    bus: RefCell<Option<gio::DBusConnection>>,
    screen: RefCell<Option<Screen>>,
    /// Another one for every screen and request, so that a late reply changes nothing.
    serial: Cell<u64>,
    busy: Cell<bool>,
    /// The check was skipped: nothing shows unless it fails.
    hidden: Cell<bool>,
    dismissed: Dismissed,
    /// Accounts left for now but not set up: offered again at the next login.
    later: RefCell<HashSet<String>>,
}

impl Setup {
    pub fn new(board: impl Board + 'static, dismissed: Dismissed) -> Rc<Self> {
        Rc::new(Self {
            board: Box::new(board),
            bus: RefCell::default(),
            screen: RefCell::default(),
            serial: Cell::new(0),
            busy: Cell::new(false),
            hidden: Cell::new(false),
            dismissed,
            later: RefCell::default(),
        })
    }

    fn show(&self, screen: Option<Screen>) {
        self.serial.set(self.serial.get() + 1);
        self.busy.set(false);
        self.hidden.set(false);
        match &screen {
            Some(screen) => self.board.put(prompt(screen)),
            None if self.screen.borrow().is_some() => self.board.close(),
            None => {}
        }
        self.screen.replace(screen);
    }

    fn screen(&self) -> Option<Screen> {
        self.screen.borrow().clone()
    }

    fn offer(&self, read: &Read, asked: bool) -> Option<Screen> {
        let left = |user: &str| self.dismissed.contains(user) || self.later.borrow().contains(user);
        screen_for(read, asked, left)
    }

    /// The person is done with this account's questions, for good only once it is set up.
    fn leave(&self, account: &Account) {
        match account.set_up {
            true => self.dismissed.add(&account.user_id),
            false => {
                self.later.borrow_mut().insert(account.user_id.clone());
            }
        }
    }

    /// What `tuna-identityd` says now. `asked` is that the person opened it.
    pub fn read(&self, read: &Read, asked: bool) {
        // Nothing said or typed for one account may stay for another.
        let gone = self.screen().is_some_and(|screen| {
            screen.user_id().is_some_and(|shown| match read {
                Read::NoAccount => true,
                Read::Account(a) => a.user_id != shown,
                Read::Unknown => false,
            })
        });
        if gone {
            self.show(None);
        }
        match self.screen() {
            None => self.show(self.offer(read, asked)),
            Some(Screen::Key(_)) if self.busy.get() => {
                if asked && self.hidden.replace(false) {
                    if let Some(screen) = self.screen() {
                        self.board.put(prompt(&screen));
                        self.board.edit(&checking);
                    }
                }
            }
            // What is being saved stays until it has been.
            Some(_) if self.busy.get() => {}
            Some(_) if asked => self.show(self.offer(read, asked)),
            Some(Screen::Key(_)) => {
                if matches!(read, Read::Account(a) if a.set_up) {
                    self.show(None);
                }
            }
            Some(Screen::Publish(shown) | Screen::Published(shown)) => {
                if let Read::Account(a) = read {
                    if a.published != shown.published {
                        self.show(self.offer(read, true));
                    }
                }
            }
            Some(Screen::NoAccount | Screen::Unavailable) => {
                if matches!(read, Read::Account(_)) {
                    self.show(self.offer(read, true));
                }
            }
        }
    }

    /// "Skip", "Not Now", "Close" and Escape.
    pub fn refuse(&self) {
        match self.screen() {
            // The check goes on, and says so if it fails.
            Some(Screen::Key(_)) if self.busy.get() => {
                self.hidden.set(true);
                self.board.close();
            }
            // What was sent can't be taken back, so there is no pretending to.
            Some(_) if self.busy.get() => {}
            Some(Screen::Key(a)) => {
                self.dismissed.add(&a.user_id);
                // The key can still be published.
                let publish = a.has_key && !a.published;
                self.show(publish.then_some(Screen::Publish(a)));
            }
            Some(Screen::Publish(a) | Screen::Published(a)) => {
                self.leave(&a);
                self.show(None);
            }
            _ => self.show(None),
        }
    }

    pub fn choose(self: &Rc<Self>, choice: i32) {
        match (choice, self.screen()) {
            (DO_IT, Some(Screen::Publish(a))) => self.publish(a, true),
            (DO_IT, Some(Screen::Published(a))) => self.publish(a, false),
            _ => self.refuse(),
        }
    }

    pub fn submit(self: &Rc<Self>, key: Typed) {
        let Some(Screen::Key(account)) = self.screen() else {
            return;
        };
        if self.busy.get() || key.is_empty() {
            return;
        }
        self.busy.set(true);
        let key = Zeroizing::new(key.into_string());
        self.board.edit(&|p| {
            p.clears += 1;
            checking(p);
        });
        let (me, serial) = (self.clone(), self.serial.get());
        glib::spawn_future_local(async move {
            let params = (key.as_str(),).to_variant();
            drop(key);
            let result = me
                .call("UseRecoveryKey", Some(params), RECOVERY_TIMEOUT)
                .await;
            let read = me.status().await;
            if me.serial.get() != serial {
                return;
            }
            let result = result.map(|_| ()).map_err(|(name, _)| name);
            me.recovered(account, result, read);
        });
    }

    fn recovered(&self, mut account: Account, result: Result<(), String>, read: Read) {
        self.busy.set(false);
        let hidden = self.hidden.replace(false);
        if let Err(name) = result {
            let why = tr(recovery_error(&name));
            if let Some(screen) = self.screen().filter(|_| hidden) {
                self.board.put(prompt(&screen));
            }
            return self.board.edit(&|p| {
                p.open = true;
                p.info = None;
                p.error = Some(why.clone());
                p.wiggles += 1;
            });
        }
        let verified = match read {
            Read::Account(now) if now.user_id == account.user_id => {
                account = now;
                Some(account.set_up)
            }
            Read::Unknown => None,
            _ => return self.show(None),
        };
        account.has_key = true;
        account.set_up = verified == Some(true);
        // Its own signal must not bring the question straight back.
        self.leave(&account);
        if hidden || account.published && account.set_up {
            return self.show(None);
        }
        let done = match verified {
            Some(true) => tr("This computer is verified and your key is backed up."),
            Some(false) => {
                tr("Your recovery key was accepted, but this computer isn’t verified yet.")
            }
            None => tr("Your recovery key was accepted."),
        };
        self.show(Some(match account.published {
            true => Screen::Published(account),
            false => Screen::Publish(account),
        }));
        self.board.edit(&|p| p.info = Some(done.clone()));
    }

    fn publish(self: &Rc<Self>, account: Account, publish: bool) {
        if self.busy.replace(true) {
            return;
        }
        self.board.edit(&|p| {
            p.choices.clear();
            p.error = None;
            p.info = Some(tr("Saving…"));
        });
        let (me, serial) = (self.clone(), self.serial.get());
        glib::spawn_future_local(async move {
            // `SetPublished` acts on whichever account is bound now, so ask again.
            let read = me.status().await;
            if me.serial.get() != serial {
                return;
            }
            match &read {
                Read::Account(a) if a.user_id == account.user_id => {}
                Read::Unknown => return me.not_saved(),
                _ => {
                    me.show(None);
                    return me.read(&read, false);
                }
            }
            let params = (publish,).to_variant();
            let result = me.call("SetPublished", Some(params), TIMEOUT).await;
            if me.serial.get() != serial {
                return;
            }
            match result {
                Ok(_) => {
                    me.leave(&account);
                    me.show(None);
                }
                Err(_) => me.not_saved(),
            }
        });
    }

    /// Shows the question again, with its buttons.
    fn not_saved(&self) {
        self.show(self.screen());
        self.board.edit(&|p| {
            p.error = Some(tr("That didn’t work. Check your connection and try again."));
        });
    }

    /// The unique name of `tuna-identityd`, started if need be, when the genuine program owns its
    /// name.
    async fn identity(bus: &gio::DBusConnection) -> Option<String> {
        let ask = |method: &'static str, params: glib::Variant| {
            bus.call_future(
                Some(DBUS),
                DBUS_PATH,
                DBUS,
                method,
                Some(&params),
                None,
                gio::DBusCallFlags::NONE,
                TIMEOUT,
            )
        };
        let _ = ask("StartServiceByName", (IDENTITY, 0u32).to_variant()).await;
        let owner = ask("GetNameOwner", (IDENTITY,).to_variant()).await.ok()?;
        let (owner,) = owner.get::<(String,)>()?;
        let (reply, fds) = bus
            .call_with_unix_fd_list_future(
                Some(DBUS),
                DBUS_PATH,
                DBUS,
                "GetConnectionCredentials",
                Some(&(owner.as_str(),).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                TIMEOUT,
                None::<&gio::UnixFDList>,
            )
            .await
            .ok()?;
        let fds = fds?;
        let facts = glib::VariantDict::new(Some(&reply.child_value(0)));
        let pid = facts.lookup::<u32>("ProcessID").ok().flatten();
        let pidfd = facts
            .lookup_value("ProcessFD", None)
            .and_then(|v| v.get::<glib::variant::Handle>())
            .and_then(|handle| fds.get(handle.0).ok());
        let pidfd = pidfd.as_ref().map(std::os::fd::AsFd::as_fd);
        tuna_shell_host::share_prompt::runs_installed("tuna-identityd", pid, pidfd).then_some(owner)
    }

    /// A call to the genuine service. The error is its D-Bus name and message.
    async fn call(
        &self,
        method: &str,
        params: Option<glib::Variant>,
        timeout: i32,
    ) -> Result<glib::Variant, (String, String)> {
        let none = || (String::new(), String::new());
        let bus = self.bus.borrow().clone().ok_or_else(none)?;
        let service = Self::identity(&bus).await.ok_or_else(|| {
            eprintln!("runa-tuna: {IDENTITY} is not the installed tuna-identityd; nothing is sent");
            none()
        })?;
        bus.call_future(
            Some(&service),
            IDENTITY_PATH,
            IDENTITY,
            method,
            params.as_ref(),
            None,
            gio::DBusCallFlags::NONE,
            timeout,
        )
        .await
        .map_err(|mut e| {
            let name = gio::DBusError::remote_error(&e).map(|name| name.to_string());
            gio::DBusError::strip_remote_error(&mut e);
            (name.unwrap_or_default(), e.message().to_owned())
        })
    }

    async fn has_account(bus: &gio::DBusConnection) -> bool {
        let objects = bus
            .call_future(
                Some(GOA),
                GOA_PATH,
                "org.freedesktop.DBus.ObjectManager",
                "GetManagedObjects",
                None,
                None,
                gio::DBusCallFlags::NONE,
                TIMEOUT,
            )
            .await;
        let Some(objects) = objects.ok().and_then(|o| o.try_child_value(0)) else {
            return false;
        };
        objects.iter().any(|object| {
            let interfaces = object.child_value(1);
            interfaces
                .iter()
                .any(|i| i.child_value(0).str() == Some(GOA_MATRIX))
        })
    }

    async fn status(&self) -> Read {
        let Some(bus) = self.bus.borrow().clone() else {
            return Read::Unknown;
        };
        // Without an account the service isn't started: it would have nothing to do.
        if !Self::has_account(&bus).await {
            return Read::NoAccount;
        }
        match self.call("WhoAmI", None, TIMEOUT).await {
            Ok(reply) => account_from(&reply),
            Err((name, message)) => match name.strip_prefix(ERROR) {
                Some("NoAccount") => Read::NoAccount,
                Some("RestoreNeeded") => {
                    let ids = self.call("ListAccounts", None, TIMEOUT).await.ok();
                    let ids = ids.and_then(|r| r.get::<(Vec<String>,)>());
                    match ids.and_then(|(ids,)| restore_user(&message, &ids)) {
                        Some(user_id) => Read::Account(Account {
                            user_id,
                            set_up: false,
                            published: false,
                            has_key: false,
                        }),
                        None => Read::Unknown,
                    }
                }
                _ => Read::Unknown,
            },
        }
    }

    pub fn look(self: &Rc<Self>, asked: bool) {
        let me = self.clone();
        glib::spawn_future_local(async move {
            let read = me.status().await;
            me.read(&read, asked);
        });
    }

    /// Follows the accounts on `bus`, and offers `Open` there.
    pub fn serve(self: &Rc<Self>, bus: &gio::DBusConnection) {
        self.bus.replace(Some(bus.clone()));
        let look = |me: &Weak<Self>| {
            if let Some(me) = me.upgrade() {
                me.look(false);
            }
        };
        let changes = [
            (IDENTITY, IDENTITY_PATH, IDENTITY, "Changed"),
            (
                GOA,
                GOA_PATH,
                "org.freedesktop.DBus.ObjectManager",
                "InterfacesAdded",
            ),
            (
                GOA,
                GOA_PATH,
                "org.freedesktop.DBus.ObjectManager",
                "InterfacesRemoved",
            ),
        ];
        for (sender, path, interface, member) in changes {
            let me = Rc::downgrade(self);
            // It lasts as long as the connection.
            #[allow(deprecated)]
            let _ = bus.signal_subscribe(
                Some(sender),
                Some(interface),
                Some(member),
                Some(path),
                None,
                gio::DBusSignalFlags::NONE,
                move |_, _, _, _, _, _| look(&me),
            );
        }
        let interface = gio::DBusNodeInfo::for_xml(XML)
            .ok()
            .and_then(|node| node.lookup_interface("org.tuna.Shell.MatrixSetup1"));
        if let Some(interface) = interface {
            let me = Rc::downgrade(self);
            let registered = bus
                .register_object(OBJECT_PATH, &interface)
                .method_call(move |_, _, _, _, _, _, invocation| {
                    // Anyone may: it only opens what the person then has to fill in.
                    if let Some(me) = me.upgrade() {
                        me.look(true);
                    }
                    invocation.return_value(None);
                })
                .build();
            match registered {
                Ok(_) => own_name(
                    bus,
                    BUS_NAME,
                    gio::BusNameOwnerFlags::DO_NOT_QUEUE,
                    || {},
                    || {},
                ),
                Err(e) => eprintln!("runa-tuna: the Matrix set up: {e}"),
            }
        }
        self.look(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Default)]
    struct Fake(Rc<RefCell<Option<Prompt>>>);

    impl Board for Fake {
        fn put(&self, prompt: Prompt) {
            self.0.replace(Some(prompt));
        }

        fn edit(&self, change: &dyn Fn(&mut Prompt)) {
            self.0.borrow_mut().iter_mut().for_each(change);
        }

        fn close(&self) {
            self.0.replace(None);
        }
    }

    impl Fake {
        fn title(&self) -> Option<String> {
            self.0.borrow().as_ref().map(|p| p.title.clone())
        }
    }

    fn account(set_up: bool, published: bool) -> Account {
        Account {
            user_id: "@ada:example.org".into(),
            set_up,
            published,
            has_key: true,
        }
    }

    fn read(set_up: bool) -> Read {
        Read::Account(account(set_up, false))
    }

    #[test]
    fn it_shows_by_itself_only_for_an_account_that_is_not_set_up_and_not_dismissed() {
        let never = |_: &str| false;
        assert_eq!(screen_for(&Read::NoAccount, false, never), None);
        assert_eq!(screen_for(&Read::Unknown, false, never), None);
        assert_eq!(
            screen_for(&Read::Unknown, true, never),
            Some(Screen::Unavailable)
        );
        assert_eq!(screen_for(&read(true), false, never), None);
        let key = Some(Screen::Key(account(false, false)));
        assert_eq!(screen_for(&read(false), false, never), key);
        assert_eq!(screen_for(&read(false), false, |_| true), None);
        assert_eq!(screen_for(&read(false), true, |_| true), key);
        assert_eq!(
            screen_for(&read(true), true, never),
            Some(Screen::Publish(account(true, false)))
        );
        assert_eq!(
            screen_for(&Read::Account(account(true, true)), true, never),
            Some(Screen::Published(account(true, true)))
        );
        assert_eq!(
            screen_for(&Read::NoAccount, true, never),
            Some(Screen::NoAccount)
        );
    }

    #[test]
    fn every_step_can_be_skipped_and_it_does_not_come_back_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tuna/dismissed");
        let fake = Fake::default();
        let setup = Setup::new(fake.clone(), Dismissed(Some(file.clone())));
        setup.read(&read(false), false);
        assert_eq!(fake.title().unwrap(), "Finish Setting Up Matrix");
        setup.refuse();
        let publish = fake.0.borrow().clone().unwrap();
        assert_eq!(publish.title, "Publish Your Identity Key?");
        // Publishing is never what Enter does.
        assert_eq!(publish.choices[0], (LEAVE, "Not Now".into()));
        for said in [
            "keys of apps",
            "linked to @ada:example.org",
            "which apps you use",
        ] {
            assert!(publish.body.contains(said), "{}", publish.body);
        }
        setup.refuse();
        assert_eq!(fake.title(), None);
        let again = Setup::new(fake.clone(), Dismissed(Some(file)));
        again.read(&read(false), false);
        assert_eq!(fake.title(), None, "not after a restart either");
        again.read(&read(false), true);
        assert!(fake.title().is_some(), "but when asked for");
    }

    #[test]
    fn a_wrong_key_can_be_tried_again_and_a_right_one_goes_on_to_publishing() {
        let fake = Fake::default();
        let setup = Setup::new(fake.clone(), Dismissed(None));
        setup.read(&read(false), false);
        let name = format!("{ERROR}BadRecoveryKey");
        setup.recovered(account(false, false), Err(name), read(false));
        let prompt = fake.0.borrow().clone().unwrap();
        assert!(prompt.open);
        assert_eq!(prompt.title, "Finish Setting Up Matrix");
        assert!(prompt.error.unwrap().contains("didn’t work"));
        setup.recovered(account(false, false), Ok(()), read(true));
        let prompt = fake.0.borrow().clone().unwrap();
        assert_eq!(prompt.title, "Publish Your Identity Key?");
        assert!(prompt.info.unwrap().contains("verified"));
    }

    #[test]
    fn it_goes_when_the_account_does_or_is_set_up_elsewhere() {
        for gone in [Read::NoAccount, read(true)] {
            let fake = Fake::default();
            let setup = Setup::new(fake.clone(), Dismissed(None));
            setup.read(&read(false), false);
            setup.read(&Read::Unknown, false);
            assert!(fake.title().is_some());
            setup.read(&gone, false);
            assert_eq!(fake.title(), None);
        }
    }

    #[test]
    fn who_am_i_is_read_and_an_expired_sign_in_asks_nothing() {
        let reply = |cross: bool, valid: bool| {
            let dict = glib::VariantDict::new(None);
            dict.insert("user-id", "@ada:example.org");
            dict.insert("cross-signed", cross);
            dict.insert("backed-up", true);
            dict.insert("published", false);
            dict.insert("credentials-valid", valid);
            glib::Variant::tuple_from_iter([dict.end()])
        };
        assert_eq!(account_from(&reply(false, true)), read(false));
        assert_eq!(account_from(&reply(true, true)), read(true));
        assert_eq!(account_from(&reply(false, false)), Read::Unknown);
    }

    fn other(set_up: bool) -> Read {
        Read::Account(Account {
            user_id: "@bob:example.org".into(),
            ..account(set_up, false)
        })
    }

    #[test]
    fn a_question_about_one_account_does_not_stay_for_another() {
        for (set_up, published) in [(true, false), (true, true)] {
            let fake = Fake::default();
            let setup = Setup::new(fake.clone(), Dismissed(None));
            setup.read(&Read::Account(account(set_up, published)), true);
            setup.read(&other(true), false);
            assert_eq!(fake.title(), None);
            setup.read(&Read::Account(account(set_up, published)), true);
            setup.read(&other(false), false);
            let prompt = fake.0.borrow().clone().unwrap();
            assert!(prompt.body.contains("@bob:example.org"));
        }
    }

    #[test]
    fn skipping_a_check_still_says_that_it_failed() {
        let fake = Fake::default();
        let setup = Setup::new(fake.clone(), Dismissed(None));
        setup.read(&read(false), false);
        setup.busy.set(true);
        setup.refuse();
        assert_eq!(fake.title(), None);
        setup.read(&read(false), false);
        assert_eq!(fake.title(), None, "a signal brings nothing back");
        setup.read(&read(false), true);
        assert!(fake.title().is_some(), "Open does, still checking");
        assert!(!fake.0.borrow().as_ref().unwrap().open);
        setup.refuse();
        let name = format!("{ERROR}BadRecoveryKey");
        setup.recovered(account(false, false), Err(name), read(false));
        let prompt = fake.0.borrow().clone().unwrap();
        assert!(prompt.open && prompt.error.unwrap().contains("didn’t work"));
        // And a skipped check that succeeds asks nothing more.
        setup.busy.set(true);
        setup.refuse();
        setup.recovered(account(false, false), Ok(()), read(true));
        assert_eq!(fake.title(), None);
    }

    #[test]
    fn saving_cannot_be_refused() {
        let fake = Fake::default();
        let setup = Setup::new(fake.clone(), Dismissed(None));
        setup.read(&read(true), true);
        setup.busy.set(true);
        setup.refuse();
        assert!(fake.title().is_some());
    }

    #[test]
    fn a_device_that_is_not_verified_is_asked_about_again_next_time() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dismissed");
        let fake = Fake::default();
        let setup = Setup::new(fake.clone(), Dismissed(Some(file.clone())));
        setup.read(&read(false), false);
        setup.recovered(account(false, false), Ok(()), read(false));
        let prompt = fake.0.borrow().clone().unwrap();
        assert!(prompt.info.unwrap().contains("isn’t verified"));
        setup.refuse();
        setup.read(&read(false), false);
        assert_eq!(fake.title(), None, "not again now");
        let next = Setup::new(fake.clone(), Dismissed(Some(file)));
        next.read(&read(false), false);
        assert!(fake.title().is_some());
    }

    #[test]
    fn restore_needed_is_about_the_account_the_service_names() {
        let accounts = ["@ada:example.org".to_owned(), "@bob:example.org".to_owned()];
        let message = "@bob:example.org's p2panda identity is backed up in secret storage";
        assert_eq!(
            restore_user(message, &accounts).as_deref(),
            Some("@bob:example.org")
        );
        assert_eq!(restore_user("something else", &accounts), None);
        assert_eq!(restore_user(message, &accounts[..1]), None);
    }
}
