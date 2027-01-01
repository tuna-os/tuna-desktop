//! Keeps the folders of a running service in step with the accounts.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::{pin, Pin};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use futures_lite::StreamExt;
use zbus::fdo::DBusProxy;
use zbus::message::Type;
use zbus::names::{BusName, OwnedUniqueName};
use zbus::{Connection, MatchRule, MessageStream};
use zeroize::Zeroizing;

use super::{
    engine, leave, list, open_drive, secret, usable, Account, Error, Names, Unmounted, Usable,
};
use super::{BUS_NAME, GRAPH, MANAGER_PATH};
use crate::open::{notify_closed, notify_kept};
use crate::schedule::{Alarm, Woken};
use crate::service::{Mounts, Served, Service, Take};

/// The usual delay of [`follow`]: one change in Settings is several signals.
pub const SETTLE: Duration = Duration::from_millis(500);

const BUS: &str = "org.freedesktop.DBus";

/// Moves a folder to the Trash. An error means that it is where it was.
pub type Trash = Arc<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;

/// The desktop's Trash, by `gio`, which renames or fails: it never copies or
/// deletes.
fn gio_trash(folder: &Path) -> io::Result<()> {
    let status = Command::new("gio")
        .arg("trash")
        .arg(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        // Its errors name the folder.
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("gio trash failed"))
    }
}

/// Following of the accounts. Dropping it ends that, also a question for a
/// password. The folders stay served.
#[must_use = "dropping it stops following the accounts"]
pub struct Following {
    alarm: Arc<Alarm>,
    /// Gives the mounts of the service when it ends.
    thread: Option<JoinHandle<Mounts>>,
}

impl Following {
    /// Ends following, as dropping does, and then unmounts every folder, for
    /// the end of the process. Waits for a folder that is being opened, so
    /// that none is mounted afterwards. Blocks, so not for a D-Bus thread.
    pub fn close(mut self) {
        self.alarm.stop();
        if let Some(Ok(mounts)) = self.thread.take().map(JoinHandle::join) {
            mounts.unmount_all();
        }
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.alarm.stop();
    }
}

/// Serves a drive for each account that [`open`](super::open) would open one
/// for, on a `connection` that [serves](crate::service::serve) no folders yet,
/// and adds and removes folders as the accounts change. A folder closed because
/// its account is removed or has Files switched off has its unsynced files
/// counted and signalled (`UnsyncedCounted`), and can be moved to the Trash
/// (`RemoveFolder`) until the account is back or following ends. A restart
/// forgets which folders these are. Goes on until the
/// result is dropped or the connection closes. Call it once for a service: two
/// drives must not share a folder.
///
/// Lists the accounts now, and again `settle` after a signal that they or
/// Online Accounts changed, for all signals up to then. A drive is closed if
/// its account is gone, switched off or not usable, and opened again if the
/// address or user name changed. A closed drive finishes its current file, its
/// files and store stay as they are, and the account's next drive is opened
/// only after that. If Online Accounts cannot list the accounts, everything
/// stays as it is until the next signal, such as its return.
///
/// An account that could not be opened is tried again at the next listing.
/// Online Accounts may wait for the user to unlock the keyring. That delays no
/// other account, but `connection` should have a method timeout.
///
/// Has a thread of its own, which keeps the connection open, so drop the
/// result before [`Connection::graceful_shutdown`].
pub async fn follow(
    connection: &Connection,
    home: &Path,
    state: &Path,
    settle: Duration,
) -> zbus::Result<Following> {
    follow_with_trash(connection, home, state, settle, Arc::new(gio_trash)).await
}

/// [`follow`], with another Trash for `RemoveFolder`.
pub async fn follow_with_trash(
    connection: &Connection,
    home: &Path,
    state: &Path,
    settle: Duration,
    trash: Trash,
) -> zbus::Result<Following> {
    start(connection, home, state, settle, trash, None, GRAPH).await
}

/// [`follow_with_trash`], with the OneDrives of Microsoft 365 accounts at
/// `graph`, such as `https://graph.microsoft.com/v1.0`, instead of Microsoft's
/// own address. Plain `http` is taken only to a loopback IP address, so this is
/// for a test against a mock Graph server.
pub async fn follow_with_graph(
    connection: &Connection,
    home: &Path,
    state: &Path,
    settle: Duration,
    trash: Trash,
    graph: &str,
) -> zbus::Result<Following> {
    start(connection, home, state, settle, trash, None, graph).await
}

/// [`follow`], with placeholders, as
/// [`open_with_placeholders`](super::open_with_placeholders) has them. A folder
/// whose drive is closed, and one whose account has no drive, is moved back to
/// a real folder, so that it can be removed.
pub async fn follow_with_placeholders(
    connection: &Connection,
    home: &Path,
    state: &Path,
    settle: Duration,
    data: &Path,
) -> zbus::Result<Following> {
    let trash = Arc::new(gio_trash);
    follow_with_placeholders_and_trash(connection, home, state, settle, data, trash).await
}

/// [`follow_with_placeholders`], with another Trash for `RemoveFolder`.
pub async fn follow_with_placeholders_and_trash(
    connection: &Connection,
    home: &Path,
    state: &Path,
    settle: Duration,
    data: &Path,
    trash: Trash,
) -> zbus::Result<Following> {
    leave(home, state, data, false);
    let data = Some(data.to_owned());
    start(connection, home, state, settle, trash, data, GRAPH).await
}

async fn start(
    connection: &Connection,
    home: &Path,
    state: &Path,
    settle: Duration,
    trash: Trash,
    data: Option<PathBuf>,
    graph: &str,
) -> zbus::Result<Following> {
    let service = Service::on(connection).await?;
    // Before the first listing, so that no change between the two is lost.
    let signals = Signals::subscribe(connection).await?;
    let alarm = Arc::<Alarm>::default();
    let mut following = Following {
        alarm: alarm.clone(),
        thread: None,
    };
    // Also of accounts that are gone, which are never opened. A damaged file
    // names none, and nothing is opened then.
    if let Ok(names) = Names::read(home, state) {
        for root in names.mounted_roots() {
            service.refuse_removal(root);
        }
    }
    let follower = Follower {
        connection: connection.clone(),
        service,
        home: home.to_owned(),
        state: state.to_owned(),
        data,
        graph: graph.to_owned(),
        settle,
        alarm,
        signals,
        due: None,
        listing: Some(Box::pin(list_first(connection.clone()))),
        slots: BTreeMap::new(),
        trash,
        names: Arc::default(),
        told: Mutex::default(),
    };
    let thread = std::thread::Builder::new()
        .name("clouddrive-accounts".into())
        .spawn(move || follower.run())?;
    following.thread = Some(thread);
    Ok(following)
}

type Listed = Result<Option<Vec<Account>>, Error>;
type Listing = Pin<Box<dyn Future<Output = Listed> + Send>>;
type Password = Pin<Box<dyn Future<Output = Option<Zeroizing<String>>> + Send>>;

/// May start Online Accounts.
async fn list_first(connection: Connection) -> Listed {
    list(&connection).await
}

/// Leaves Online Accounts alone if it does not run: one that crashes at each
/// start would otherwise be started again and again.
async fn list_again(connection: Connection) -> Listed {
    if owner(&connection).await.is_none() {
        return Ok(None);
    }
    list(&connection).await
}

/// The connection that has the name of Online Accounts.
async fn owner(connection: &Connection) -> Option<OwnedUniqueName> {
    let bus = DBusProxy::new(connection).await.ok()?;
    let name = BusName::try_from(BUS_NAME).ok()?;
    bus.get_name_owner(name).await.ok()
}

/// The signals that the accounts may have changed. What they say about it is
/// not used.
struct Signals {
    accounts: MessageStream,
    owners: MessageStream,
    /// Whose signals count. The bus also delivers those that any program sends
    /// to this connection directly.
    owner: Option<OwnedUniqueName>,
}

impl Signals {
    async fn subscribe(connection: &Connection) -> zbus::Result<Self> {
        let accounts = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(BUS_NAME)
            .path_namespace(MANAGER_PATH)
            .build()?;
        let owners = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(BUS)
            .interface(BUS)
            .member("NameOwnerChanged")
            .add_arg(BUS_NAME)
            .build()?;
        Ok(Self {
            accounts: MessageStream::for_match_rule(accounts, connection, None).await?,
            owners: MessageStream::for_match_rule(owners, connection, None).await?,
            // After the subscription: a later owner is in the stream.
            owner: owner(connection).await,
        })
    }

    /// Reads all there are, and tells whether one counts. A full queue would
    /// hold up the whole connection.
    fn poll(&mut self, cx: &mut Context<'_>) -> bool {
        let mut changed = false;
        while let Poll::Ready(Some(message)) = self.owners.poll_next(cx) {
            let Ok(message) = message else { continue };
            if message.header().sender().is_none_or(|name| name != BUS) {
                continue;
            }
            let Ok((_, _, new)) = message.body().deserialize::<(String, String, String)>() else {
                continue;
            };
            // Empty if there is none now.
            self.owner = OwnedUniqueName::try_from(new).ok();
            changed = true;
        }
        while let Poll::Ready(Some(message)) = self.accounts.poll_next(cx) {
            let Ok(message) = message else { continue };
            let header = message.header();
            let from_owner = match (header.sender(), &self.owner) {
                (Some(sender), Some(owner)) => sender == owner,
                _ => false,
            };
            let member = header.member().map(|member| member.as_str());
            changed |= from_owner
                && matches!(
                    member,
                    Some("InterfacesAdded" | "InterfacesRemoved" | "PropertiesChanged")
                );
        }
        changed
    }
}

/// What there is for one account ID.
#[derive(Default)]
struct Slot {
    /// The account in the last listing, if it can be used.
    wanted: Option<Usable>,
    /// The last listing does not have it with Files on: it was removed, or
    /// Files was switched off.
    gone: bool,
    /// The last listing was not acted upon yet: one try for each.
    due: bool,
    /// A try to open a drive ended without one, on a turn that is not the
    /// one of the listing, and the folder is not yet looked at. Taken once.
    unused: bool,
    asking: Option<Asking>,
    open: Option<Open>,
    /// Whether the last drive is gone, which may be after it was closed. `None`
    /// once it is, and if there was none.
    released: Option<Arc<AtomicBool>>,
}

struct Asking {
    identity: String,
    password: Password,
}

struct Open {
    identity: String,
    served: Arc<Served>,
}

/// What the thread does: it polls everything it waits for, and sleeps until its
/// alarm says that one of them may be ready.
struct Follower {
    connection: Connection,
    service: Service,
    home: PathBuf,
    state: PathBuf,
    /// Of the content folders, with placeholders.
    data: Option<PathBuf>,
    /// Where the OneDrives are.
    graph: String,
    settle: Duration,
    alarm: Arc<Alarm>,
    signals: Signals,
    /// When the accounts are to be listed again.
    due: Option<Instant>,
    listing: Option<Listing>,
    slots: BTreeMap<String, Slot>,
    trash: Trash,
    /// Held while the folder names are changed, also by a removal.
    names: Arc<Mutex<()>>,
    /// The accounts whose folder was said not to be mounted, so that a later
    /// try does not say it again. It is once per account ID and service run,
    /// also if the account is removed and added again.
    told: Mutex<BTreeSet<String>>,
}

impl Follower {
    fn run(mut self) -> Mounts {
        let connection = self.connection.clone();
        let mut closed = pin!(connection.closed());
        let waker = Waker::from(self.alarm.clone());
        let mut cx = Context::from_waker(&waker);
        while closed.as_mut().poll(&mut cx).is_pending() {
            self.advance(&mut cx);
            // A listing that is running comes before the next one.
            let due = self.due.filter(|_| self.listing.is_none());
            if self.alarm.wait(due, None) == Woken::Stopped {
                break;
            }
        }
        // Nothing would notice any more that an account is back.
        self.service.keep_all();
        self.service.mounts()
    }

    /// Goes on with everything as far as it can without waiting.
    fn advance(&mut self, cx: &mut Context<'_>) {
        if self.signals.poll(cx) && self.due.is_none() {
            self.due = Some(Instant::now() + self.settle);
        }
        if self.listing.is_none() && self.due.is_some_and(|due| due <= Instant::now()) {
            self.due = None;
            self.listing = Some(Box::pin(list_again(self.connection.clone())));
        }
        let mut listed_accounts = false;
        if let Some(listing) = &mut self.listing {
            if let Poll::Ready(listed) = listing.as_mut().poll(cx) {
                self.listing = None;
                // Otherwise nothing is known, and nothing changes.
                if let Ok(Some(accounts)) = listed {
                    self.want(accounts);
                    listed_accounts = true;
                }
            }
        }
        let mut slots = std::mem::take(&mut self.slots);
        slots.retain(|id, slot| self.advance_slot(id, slot, cx));
        self.slots = slots;
        // A try may end on a later turn than its listing: the password comes
        // from Online Accounts when it comes, and the old drive may be closing.
        let ended: Vec<String> = self
            .slots
            .iter_mut()
            .filter_map(|(id, slot)| std::mem::take(&mut slot.unused).then(|| id.clone()))
            .collect();
        if listed_accounts || !ended.is_empty() {
            self.move_back_unused(listed_accounts, &ended);
        }
    }

    /// Moves the folder of the account `id` back to a real one, if it is
    /// entered, and lets `RemoveFolder` remove it then, or else keeps that
    /// refused. With a busy mount, which is unmounted lazily, the files open in
    /// it stay served from the moved folder, so nothing is lost; `RemoveFolder`
    /// waits for the end of that mount. The caller holds the names lock.
    fn move_back(&self, names: &mut Names, id: &str, data: &Path) {
        let Some(root) = names.root_of(id) else {
            return;
        };
        if names.move_back(id, data).is_ok() {
            self.service.allow_removal(&root);
        } else {
            super::not_mounted();
            self.service.refuse_removal(root);
        }
    }

    /// Moves back each entered folder whose account has no drive, is not asking
    /// for a password and has no try to open one due. One that waits for the
    /// keyring to be unlocked stays. All of them are looked at for a listing
    /// that Online Accounts gave (`listed`), else only the `ended` ones, whose
    /// try to open a drive has just ended without one.
    fn move_back_unused(&self, listed: bool, ended: &[String]) {
        let Some(data) = self.data.as_deref() else {
            return;
        };
        let _names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        let Ok(mut names) = Names::read(&self.home, &self.state) else {
            return;
        };
        let unused = |id: &&String| {
            let slot = self.slots.get(*id);
            slot.is_none_or(|slot| slot.open.is_none() && slot.asking.is_none() && !slot.due)
        };
        let ids: Vec<String> = names
            .layouts
            .keys()
            .filter(|id| listed || ended.contains(*id))
            .filter(unused)
            .cloned()
            .collect();
        for id in ids {
            self.move_back(&mut names, &id, data);
        }
    }

    fn want(&mut self, accounts: Vec<Account>) {
        for id in accounts.iter().filter_map(|account| account.id.as_deref()) {
            self.service.keep(id);
        }
        for (id, slot) in &mut self.slots {
            slot.wanted = None;
            // Also one that cannot be used, such as one that needs attention.
            slot.gone = !accounts.iter().any(|a| a.id.as_ref() == Some(id));
        }
        for account in usable(accounts)
            .into_iter()
            .filter_map(|(_, account)| account.ok())
        {
            let slot = self.slots.entry(account.id.clone()).or_default();
            slot.wanted = Some(account);
            slot.gone = false;
            slot.due = true;
        }
    }

    /// Returns whether there is anything left to keep of the slot.
    fn advance_slot(&self, id: &str, slot: &mut Slot, cx: &mut Context<'_>) -> bool {
        let identity = slot.wanted.as_ref().map(Usable::identity);
        let is_wanted = |of: &String| Some(of) == identity.as_ref();
        if let Some(open) = slot.open.take_if(|open| !is_wanted(&open.identity)) {
            self.service.remove(&open.served);
            // Before anything counts or removes the files: they are in the
            // place of the folder when it is done.
            if let Some(data) = self.data.as_deref() {
                let _names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
                if let Ok(mut names) = Names::read(&self.home, &self.state) {
                    self.move_back(&mut names, id, data);
                }
            }
            if slot.gone {
                let take = self.take(id);
                self.service.offer_removal(id, open.served.clone(), take);
                self.service.count_unsynced(open.served);
            }
        }
        // Dropping the question ends the wait for its answer.
        slot.asking.take_if(|asking| !is_wanted(&asking.identity));

        // Set before the alarm is given, so this cannot miss it.
        let gone = |released: &mut Arc<AtomicBool>| released.load(Ordering::Acquire);
        slot.released.take_if(gone);
        let Some(account) = &slot.wanted else {
            return slot.released.is_some();
        };
        let mut tried = false;
        while slot.released.is_none() {
            if slot.asking.is_none() {
                if !std::mem::take(&mut slot.due) {
                    break;
                }
                tried = true;
                slot.asking = self.ask(account);
            }
            let Some(asking) = &mut slot.asking else {
                break;
            };
            let Poll::Ready(password) = asking.password.as_mut().poll(cx) else {
                break;
            };
            slot.asking = None;
            tried = true;
            if let Some((open, released)) = self.open(account, password) {
                slot.open = Some(open);
                slot.released = Some(released);
            }
        }
        // Once, for the try that ended: with a drive, or one that is waited for,
        // the folder stays as it is.
        slot.unused = tried
            && slot.open.is_none()
            && slot.asking.is_none()
            && slot.released.is_none()
            && !slot.due;
        true
    }

    /// How the folder of the account `id` is removed.
    fn take(&self, id: &str) -> Take {
        let (home, state) = (self.home.clone(), self.state.clone());
        let (trash, names, id) = (self.trash.clone(), self.names.clone(), id.to_owned());
        Box::new(move |root| {
            let _names = names.lock().unwrap_or_else(PoisonError::into_inner);
            // Read first: with a damaged file nothing is moved.
            let mut folders = Names::read(&home, &state).map_err(io::Error::other)?;
            trash(Path::new(root))?;
            Ok(folders.forget(&id).is_ok())
        })
    }

    /// `None` if the folder of the account is missing: that needs no password.
    fn ask(&self, account: &Usable) -> Option<Asking> {
        let names = Names::read(&self.home, &self.state).ok()?;
        names.mountable(&account.id, self.data.as_deref()).ok()?;
        names.existing(&account.id).ok()?;
        let (connection, path) = (self.connection.clone(), account.path.clone());
        let onedrive = account.is_onedrive();
        Some(Asking {
            identity: account.identity(),
            password: Box::pin(async move { secret(&connection, onedrive, &path).await }),
        })
    }

    /// `None` if it cannot be opened now.
    fn open(
        &self,
        account: &Usable,
        secret: Option<Zeroizing<String>>,
    ) -> Option<(Open, Arc<AtomicBool>)> {
        let _names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        let mut names = Names::read(&self.home, &self.state).ok()?;
        let tell = |how: Unmounted, name: &str| {
            let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
            if told.insert(account.id.clone()) {
                match how {
                    Unmounted::Kept => notify_kept(name),
                    Unmounted::Closed => notify_closed(name),
                }
            }
        };
        let engine = engine(&self.connection, account, secret, &self.graph);
        let folder = open_drive(account, engine, &mut names, self.data.as_deref(), &tell);
        // Also if it failed: a folder that could not be moved back stays one.
        for root in names.mounted_roots() {
            self.service.refuse_removal(root);
        }
        let folder = folder.ok()?;
        // A folder that stays a real one may be removed once it is closed.
        if let Some(root) = names
            .root_of(&account.id)
            .filter(|_| !names.layouts.contains_key(&account.id))
        {
            self.service.allow_removal(&root);
        }
        let released = Arc::<AtomicBool>::default();
        let (tell, alarm) = (released.clone(), self.alarm.clone());
        let served = self.service.add(folder, move || {
            tell.store(true, Ordering::Release);
            alarm.resume();
        });
        let open = Open {
            identity: account.identity(),
            served: served.ok()?,
        };
        Some((open, released))
    }
}
