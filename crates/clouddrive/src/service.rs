//! `org.tuna.CloudDrive1` over [`Drive`]s. The interface is unstable until a
//! real engine ships (ADR 0020). Paths are absolute local paths. Nothing here
//! returns or logs a credential, or an engine's own error text.
//!
//! [`serve`] also serves the shell's search, `org.gnome.Shell.SearchProvider2`,
//! over the drives (`service/search.rs`).
//!
//! [`serve`] only answers calls. [`start_syncing`] makes the service sync its
//! drives by itself, and [`follow_conditions`] makes it pause by itself. Folders
//! can come and go while it runs: [`accounts::follow`](crate::accounts::follow)
//! adds and removes them.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use futures_lite::future;
use zbus::connection::Builder;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::Connection;

use crate::conditions::Watch;
use crate::drive::{
    Asked, Drive, DriveError, Event, ItemState, Outcome, Overall, ShareRequest, Sink,
};
use crate::engine::{Access, EngineError, ListedShare, Recipient, Share, ShareKind, Version};
use crate::mount::Mounted;
use crate::pause::{Conditions, Pause, Reason};
use crate::schedule::{Alarm, Quiet, Schedule, Woken};

mod confirm;
mod location;
mod recent;
mod removal;
mod search;

pub(crate) use confirm::Values;
pub use confirm::{Confirmation, Role};
pub(crate) use removal::Take;

pub const NAME: &str = "org.tuna.CloudDrive";
pub const PATH: &str = "/org/tuna/CloudDrive";
pub const INTERFACE: &str = "org.tuna.CloudDrive1";

/// A drive and the name people know it by, such as `OneDrive`.
pub struct Folder {
    name: String,
    root: String,
    /// Of a drive whose root is a mount, for as long as the drive is open.
    mounted: Mutex<Option<Mounted>>,
    /// Whether that mount's session still runs, which is also so after the
    /// mount was dropped: a busy one is unmounted lazily and goes on serving
    /// what is open in it.
    mount_alive: Option<Arc<AtomicBool>>,
    drive: Arc<Drive>,
    /// That of the account, if the drive is of one.
    location: Option<location::Location>,
}

impl Folder {
    pub fn new(name: impl Into<String>, drive: Drive) -> Self {
        Self::shared(name, Arc::new(drive), None)
    }

    /// As [`new`](Self::new), for a drive that [`mounted`](crate::mount) has
    /// at its root, if that is given.
    pub(crate) fn shared(
        name: impl Into<String>,
        drive: Arc<Drive>,
        mounted: Option<Mounted>,
    ) -> Self {
        Self {
            name: name.into(),
            root: drive.root().to_string_lossy().into_owned(),
            mount_alive: mounted.as_ref().map(Mounted::alive),
            mounted: Mutex::new(mounted),
            drive,
            location: None,
        }
    }

    /// The drive is of the account of `user` at the collection `address`, an
    /// `https` address without a user, so its GVfs location maps to it.
    #[must_use]
    pub fn with_location(mut self, address: &str, user: &str) -> Self {
        self.location = location::Location::new(address, user);
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn drive(&self) -> &Drive {
        &self.drive
    }

    /// `path` relative to the root, if it is below it. The drive checks the
    /// rest.
    fn relative<'p>(&self, path: &'p str) -> Option<&'p str> {
        path.strip_prefix(self.root.as_str())?.strip_prefix('/')
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.tuna.CloudDrive.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    InvalidPath(String),
    NotFound(String),
    UnsyncedChanges(String),
    NoWebUrl(String),
    NoVersions(String),
    NoSharing(String),
    WebOnly(String),
    Offline(String),
    HeldChanged(String),
    UnsyncedChanged(String),
    /// The person did not confirm a share change.
    Declined(String),
    /// Another share change is being confirmed, or one was asked just now.
    Busy(String),
    /// Nobody can be asked to confirm a share change.
    NoConfirmation(String),
    /// What was to be confirmed changed.
    Changed(String),
    UnsupportedShare(String),
    /// The server may hold a share that was not confirmed.
    CheckShare(String),
    Failed(String),
}

impl From<DriveError> for Error {
    fn from(error: DriveError) -> Self {
        let text = error.to_string();
        match error {
            DriveError::InvalidPath => Self::InvalidPath(text),
            DriveError::NotFound | DriveError::NoShare => Self::NotFound(text),
            DriveError::UnsupportedShare => Self::UnsupportedShare(text),
            DriveError::ShareChanged => Self::Changed(text),
            DriveError::InvalidRequest => Self::Failed(text),
            DriveError::Unsynced => Self::UnsyncedChanges(text),
            DriveError::NoWebUrl => Self::NoWebUrl(text),
            DriveError::NoVersions => Self::NoVersions(text),
            DriveError::NoSharing => Self::NoSharing(text),
            DriveError::WebOnly => Self::WebOnly(text),
            DriveError::HeldChanged => Self::HeldChanged(text),
            DriveError::Engine(EngineError::Offline) => Self::Offline(text),
            DriveError::Held
            | DriveError::Open
            | DriveError::BadQuery
            | DriveError::Limited
            | DriveError::Engine(_)
            | DriveError::Local(_) => Self::Failed(text),
        }
    }
}

fn wire(state: ItemState) -> &'static str {
    match state {
        ItemState::OnlineOnly => "online-only",
        ItemState::Syncing => "syncing",
        ItemState::Synced => "synced",
        ItemState::WebOnly => "web-only",
        ItemState::Folder => "folder",
        ItemState::Error => "error",
    }
}

fn wire_overall(state: Overall) -> &'static str {
    match state {
        Overall::Paused => "paused",
        Overall::Error => "error",
        Overall::Offline => "offline",
        Overall::Syncing => "syncing",
        Overall::UpToDate => "up-to-date",
    }
}

/// Empty if syncing is not paused.
fn wire_reason(reason: Option<Reason>) -> &'static str {
    match reason {
        None => "",
        Some(Reason::User) => "user",
        Some(Reason::Metered) => "metered",
        Some(Reason::PowerSaver) => "power-saver",
    }
}

fn wire_kind(kind: ShareKind) -> &'static str {
    match kind {
        ShareKind::Person => "person",
        ShareKind::Group => "group",
        ShareKind::PublicLink => "public-link",
        ShareKind::Other => "other",
    }
}

/// (kind, access, recipient's name, empty if it has none).
fn wire_share(share: Share) -> (String, String, String) {
    let kind = wire_kind(share.kind);
    let access = match share.access {
        Access::View => "view",
        Access::Edit => "edit",
    };
    let name = share.name.unwrap_or_default();
    (kind.to_owned(), access.to_owned(), name)
}

fn wire_access(access: &str) -> Result<Access, DriveError> {
    match access {
        "view" => Ok(Access::View),
        "edit" => Ok(Access::Edit),
        _ => Err(DriveError::InvalidRequest),
    }
}

/// The state over all drives, and how many files are syncing or waiting.
type Status = (Overall, u32);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A folder from when it is served until the last call or sync that uses it
/// has ended, which may be after it was removed.
pub(crate) struct Served {
    folder: Folder,
    /// Whether signals about its files are sent. Locked while one is, so that
    /// none follows the removal.
    signals: Mutex<bool>,
    /// The held files `HeldFilesChanged` last told of, at first none. Locked
    /// from reading them until the signal is sent, after `signals`.
    told_held: Mutex<Vec<String>>,
    /// The pinned files that `PinnedChanged` last told of, at first those the
    /// drive was opened with. Locked like `told_held`.
    told_pinned: Mutex<BTreeSet<String>>,
    searches: Arc<search::Turn>,
    /// The same for `ListRecent`, which must not give up a search.
    recents: Arc<search::Turn>,
    /// Set once the folder is removed.
    closed: Gone,
}

impl Served {
    /// Whether the mount of the folder, if it had one, is still in use: files
    /// open in it are served from the folder, wherever that is now.
    fn mount_is_active(&self) -> bool {
        let alive = self.folder.mount_alive.as_ref();
        alive.is_some_and(|alive| alive.load(Ordering::Acquire))
    }

    fn new(folder: Folder) -> Arc<Self> {
        let pinned = folder.drive.pinned();
        Arc::new(Self {
            told_pinned: Mutex::new(pinned.into_iter().collect()),
            folder,
            signals: Mutex::new(true),
            told_held: Mutex::default(),
            searches: Arc::default(),
            recents: Arc::default(),
            closed: Gone::default(),
        })
    }
}

/// Something that goes once, and can be waited for.
#[derive(Default)]
struct Gone(Mutex<(bool, Vec<Waker>)>);

impl Gone {
    fn is_set(&self) -> bool {
        lock(&self.0).0
    }

    fn set(&self) {
        let mut state = lock(&self.0);
        state.0 = true;
        state.1.drain(..).for_each(Waker::wake);
    }

    async fn wait(&self) {
        future::poll_fn(|context| {
            let mut state = lock(&self.0);
            if state.0 {
                return Poll::Ready(());
            }
            let waker = context.waker();
            if !state.1.iter().any(|known| known.will_wake(waker)) {
                state.1.push(waker.clone());
            }
            Poll::Pending
        })
        .await;
    }
}

struct Entry {
    served: Arc<Served>,
    /// That of the worker that syncs the drive. `None` until syncing starts.
    alarm: Option<Arc<Alarm>>,
}

impl Entry {
    fn status(&self) -> crate::drive::Status {
        let pending = self
            .alarm
            .as_ref()
            .map(|alarm| alarm.pending())
            .unwrap_or_default();
        self.served
            .folder
            .drive
            .status_with_pending(pending.files.iter(), pending.unknown)
    }
}

/// The folders and the pause. Under one lock, so that a call, a change of the
/// conditions and a change of the folders apply one after the other.
#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    /// Also for the folders that are added later.
    pause: Pause,
    /// The alarm of the thread whose conditions count, if [`follow_conditions`]
    /// started one.
    follower: Option<Arc<Alarm>>,
    /// Which [`start_syncing`] is in force, if any, and its schedule.
    syncing: Option<(Arc<()>, Schedule)>,
}

impl State {
    fn paused(&self) -> bool {
        self.pause.reason().is_some()
    }

    /// Pauses or resumes the drives as `pause` now says. The end of a pause
    /// wakes each worker, and one reason after another does not.
    fn apply_pause(&self) {
        let paused = self.paused();
        for Entry { served, alarm } in &self.entries {
            let drive = &served.folder.drive;
            let resumed = drive.paused() && !paused;
            drive.set_paused(paused);
            if let Some(alarm) = alarm.as_ref().filter(|_| resumed) {
                alarm.resume();
            }
        }
    }
}

struct Shared {
    /// Never locked during a transfer or while a signal is sent.
    state: Mutex<State>,
    /// The last one signalled, at first the one the service started with.
    /// Locked from reading the status until its signal is sent, so that the
    /// last signal is always the current status.
    signalled: Mutex<Status>,
    /// The same for the reason of the pause. At first there is none.
    signalled_reason: Mutex<Option<Reason>>,
    /// The closed folders that may be removed, by account ID. In memory only.
    removable: Mutex<BTreeMap<String, Arc<removal::Removable>>>,
    /// Which share request may ask the person.
    confirmations: confirm::Confirmations,
    /// The roots that are mount points, which may not be removed.
    mounted: Mutex<BTreeSet<String>>,
}

impl Shared {
    fn new(folders: Vec<Folder>, confirmation: Confirmation) -> Self {
        let entries = folders.into_iter().map(|folder| Entry {
            served: Served::new(folder),
            alarm: None,
        });
        let state = State {
            entries: entries.collect(),
            ..State::default()
        };
        let shared = Self {
            state: Mutex::new(state),
            signalled: Mutex::new((Overall::UpToDate, 0)),
            signalled_reason: Mutex::default(),
            removable: Mutex::default(),
            confirmations: confirm::Confirmations::new(confirmation),
            mounted: Mutex::default(),
        };
        *lock(&shared.signalled) = shared.overall();
        shared
    }

    /// The state over all drives, and how many files are syncing or waiting.
    fn overall(&self) -> Status {
        let state = lock(&self.state);
        let start = if state.paused() {
            Overall::Paused
        } else {
            Overall::UpToDate
        };
        let entries = state.entries.iter();
        let each = entries.map(Entry::status);
        let (state, files) = each.fold((start, 0_usize), |(state, files), drive| {
            (state.min(drive.state), files + drive.files)
        });
        (state, files.try_into().unwrap_or(u32::MAX))
    }

    fn set_user_pause(&self, paused: bool) {
        let mut state = lock(&self.state);
        state.pause.set_user(paused);
        state.apply_pause();
    }

    /// Lets the conditions of the thread with this alarm count from now on, and
    /// stops the one before.
    fn set_follower(&self, alarm: &Arc<Alarm>) {
        if let Some(replaced) = lock(&self.state).follower.replace(alarm.clone()) {
            replaced.stop();
        }
    }

    /// Does nothing if another thread has replaced the one with this alarm.
    fn set_conditions(&self, alarm: &Arc<Alarm>, conditions: Conditions) {
        let mut state = lock(&self.state);
        let follower = state.follower.as_ref();
        if follower.is_some_and(|follower| Arc::ptr_eq(follower, alarm)) {
            state.pause.set_conditions(conditions);
            state.apply_pause();
        }
    }

    /// The folder that holds `path`, and `path` relative to it.
    fn find(&self, path: &str) -> Option<(Arc<Served>, String)> {
        lock(&self.state).entries.iter().find_map(|entry| {
            let relative = entry.served.folder.relative(path)?;
            Some((entry.served.clone(), relative.to_owned()))
        })
    }

    /// The drive and the path in it of a GVfs URI.
    fn locate(&self, uri: &str) -> Option<(Arc<Served>, String)> {
        lock(&self.state).entries.iter().find_map(|entry| {
            let relative = entry.served.folder.location.as_ref()?.relative(uri)?;
            Some((entry.served.clone(), relative))
        })
    }

    /// The folder with exactly this root.
    fn folder(&self, root: &str) -> Option<Arc<Served>> {
        let state = lock(&self.state);
        let mut folders = state.entries.iter().map(|entry| &entry.served);
        folders.find(|served| served.folder.root == root).cloned()
    }

    /// Wakes the worker of a drive, if it has one, as the end of a pause does.
    fn sync_soon(&self, served: &Arc<Served>) {
        let state = lock(&self.state);
        let mut entries = state.entries.iter();
        let entry = entries.find(|entry| Arc::ptr_eq(&entry.served, served));
        if let Some(alarm) = entry.and_then(|entry| entry.alarm.as_ref()) {
            alarm.resume();
        }
    }

    /// Runs `work` on a drive. Signals its events, unless the folder was
    /// removed, and the overall status after each of them and at the end: a
    /// file that is gone or a service that is offline changes it without an
    /// event. Blocks, so not for a D-Bus thread.
    fn signalling<R>(
        &self,
        served: &Served,
        emitter: &SignalEmitter<'_>,
        work: impl FnOnce(&Drive, Sink) -> R,
    ) -> R {
        let result = work(&served.folder.drive, &|event| {
            {
                let signals = lock(&served.signals);
                if *signals {
                    // Fails only when the bus is gone, and any caller with it.
                    let _ = zbus::block_on(emit(emitter, &served.folder, event));
                }
            }
            self.signal_status(emitter);
        });
        self.signal_status(emitter);
        self.signal_held(served, emitter);
        self.signal_pinned(served, emitter);
        result
    }

    /// Signals each file and folder of a drive that was pinned or unpinned since the
    /// last time, unless the folder was removed. Blocks, so not for a D-Bus
    /// thread.
    fn signal_pinned(&self, served: &Served, emitter: &SignalEmitter<'_>) {
        let signals = lock(&served.signals);
        if !*signals {
            return;
        }
        let mut told = lock(&served.told_pinned);
        let pinned: BTreeSet<_> = served.folder.drive.pinned().into_iter().collect();
        for path in told.symmetric_difference(&pinned) {
            emit_pinned(emitter, &served.folder, path, pinned.contains(path));
        }
        *told = pinned;
    }

    /// Signals that the held files of a folder changed, if they did since the
    /// last time, unless the folder was removed. Blocks, so not for a D-Bus
    /// thread.
    fn signal_held(&self, served: &Served, emitter: &SignalEmitter<'_>) {
        let signals = lock(&served.signals);
        if !*signals {
            return;
        }
        let mut told = lock(&served.told_held);
        let held = served.folder.drive.held_files().unwrap_or_default();
        if *told != held {
            *told = held;
            let signal = CloudDrive::held_files_changed(emitter, &served.folder.root);
            // Fails only when the bus is gone.
            let _ = zbus::block_on(signal);
        }
    }

    /// Signals the status if it is not the last one signalled. Blocks, so not
    /// for a D-Bus thread.
    fn signal_status(&self, emitter: &SignalEmitter<'_>) {
        let mut signalled = lock(&self.signalled);
        let status = self.overall();
        if std::mem::replace(&mut *signalled, status) != status {
            let (state, files) = status;
            let signal = CloudDrive::status_changed(emitter, wire_overall(state), files);
            // Fails only when the bus is gone.
            let _ = zbus::block_on(signal);
        }
    }

    /// Signals the reason of the pause and the status, each if it is not the
    /// last one signalled. Blocks, so not for a D-Bus thread.
    fn signal_pause(&self, emitter: &SignalEmitter<'_>) {
        {
            let mut signalled = lock(&self.signalled_reason);
            let reason = lock(&self.state).pause.reason();
            if std::mem::replace(&mut *signalled, reason) != reason {
                let signal = CloudDrive::pause_reason_changed(emitter, wire_reason(reason));
                // Fails only when the bus is gone.
                let _ = zbus::block_on(signal);
            }
        }
        self.signal_status(emitter);
    }
}

/// The folders of a service that may be mounted. Does not keep them.
pub(crate) struct Mounts(Weak<Shared>);

impl Mounts {
    /// Unmounts every served folder, lazily if it is busy. They stay served,
    /// so this is for the end of the process.
    pub(crate) fn unmount_all(&self) {
        let Some(shared) = self.0.upgrade() else {
            // Their drop has unmounted them.
            return;
        };
        let state = lock(&shared.state);
        let served: Vec<_> = state.entries.iter().map(|e| e.served.clone()).collect();
        drop(state);
        for served in served {
            drop(lock(&served.folder.mounted).take());
        }
    }
}

/// The service on a connection, to change its folders while it runs. Holds the
/// connection open.
pub(crate) struct Service {
    shared: Arc<Shared>,
    emitter: SignalEmitter<'static>,
}

impl Service {
    /// The one that `connection` [serves](serve).
    pub(crate) async fn on(connection: &Connection) -> zbus::Result<Self> {
        let service = connection
            .object_server()
            .interface::<_, CloudDrive>(PATH)
            .await?;
        let shared = service.get().await.0.clone();
        let emitter = SignalEmitter::new(connection, PATH)?.into_owned();
        Ok(Self { shared, emitter })
    }

    pub(crate) fn mounts(&self) -> Mounts {
        Mounts(Arc::downgrade(&self.shared))
    }

    /// Serves one more folder, which is paused if the service is and syncs by
    /// itself if the others do. `released` is called once its drive is gone:
    /// after its removal, and after the last call or sync that uses it. Only
    /// then may another drive have the same folder or store. Blocks, so not for
    /// a D-Bus thread.
    pub(crate) fn add(
        &self,
        folder: Folder,
        released: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Arc<Served>> {
        folder.drive.when_gone(released);
        let served = Served::new(folder);
        {
            let mut state = lock(&self.shared.state);
            served.folder.drive.set_paused(state.paused());
            let schedule = state.syncing.as_ref().map(|(_, schedule)| *schedule);
            let alarm = schedule.map(|schedule| self.start_worker(&served, schedule));
            state.entries.push(Entry {
                served: served.clone(),
                alarm: alarm.transpose()?,
            });
        }
        self.shared.signal_status(&self.emitter);
        Ok(served)
    }

    /// Stops serving a folder: it is not listed any more, and no signal about
    /// its files follows. A sync, and keeping or freeing a folder, end after
    /// their current file. Leaves everything on disk. Blocks, so not for a
    /// D-Bus thread.
    pub(crate) fn remove(&self, served: &Arc<Served>) {
        {
            let mut state = lock(&self.shared.state);
            state.entries.retain(|entry| {
                let keep = !Arc::ptr_eq(&entry.served, served);
                if let Some(alarm) = entry.alarm.as_ref().filter(|_| !keep) {
                    alarm.stop();
                }
                keep
            });
            // No longer in the list, so the end of a pause cannot undo it.
            served.folder.drive.set_paused(true);
        }
        served.folder.drive.close();
        served.closed.set();
        // The drive is closed: its mount goes with it.
        drop(lock(&served.folder.mounted).take());
        {
            let mut signals = lock(&served.signals);
            *signals = false;
            // Nothing of a folder that is not listed is held.
            if !std::mem::take(&mut *lock(&served.told_held)).is_empty() {
                let root = &served.folder.root;
                let signal = CloudDrive::held_files_changed(&self.emitter, root);
                // Fails only when the bus is gone.
                let _ = zbus::block_on(signal);
            }
            // Nor pinned. A pin may not have been told of yet.
            let mut pinned = std::mem::take(&mut *lock(&served.told_pinned));
            pinned.extend(served.folder.drive.pinned());
            for path in pinned {
                emit_pinned(&self.emitter, &served.folder, &path, false);
            }
        }
        self.shared.signal_status(&self.emitter);
    }

    /// Signals [how many files](Drive::unsynced_files) of a removed folder are
    /// left unsynced. Counts on a thread of its own, after the drive's running
    /// operation, and keeps the drive until then.
    pub(crate) fn count_unsynced(&self, served: Arc<Served>) {
        let emitter = self.emitter.clone();
        let root = served.folder.root.clone();
        let spawned = std::thread::Builder::new()
            .name("clouddrive-count".into())
            .spawn(move || {
                let files = served.folder.drive.unsynced_files();
                let files = files.and_then(|files| i64::try_from(files).ok());
                let root = &served.folder.root;
                let signal = CloudDrive::unsynced_counted(&emitter, root, files.unwrap_or(-1));
                // Fails only when the bus is gone.
                let _ = zbus::block_on(signal);
            });
        if spawned.is_err() {
            let signal = CloudDrive::unsynced_counted(&self.emitter, &root, -1);
            let _ = zbus::block_on(signal);
        }
    }

    /// Lets `RemoveFolder` remove the folder of the account `id`, which was
    /// closed because the account is gone. Keeps the drive until the folder
    /// is removed or [kept](Self::keep).
    pub(crate) fn offer_removal(&self, id: &str, served: Arc<Served>, take: removal::Take) {
        let removable = removal::Removable::new(served, take);
        lock(&self.shared.removable).insert(id.to_owned(), Arc::new(removable));
    }

    /// `RemoveFolder` of the folder at `root` fails from now on: it is a
    /// mount point, and its files are elsewhere.
    pub(crate) fn refuse_removal(&self, root: String) {
        lock(&self.shared.mounted).insert(root);
    }

    /// `RemoveFolder` of the folder at `root` may work again: it was moved back
    /// to a real folder. An old mount of it that is still in use holds it back.
    pub(crate) fn allow_removal(&self, root: &str) {
        lock(&self.shared.mounted).remove(root);
    }

    /// The account `id` is back: its folder may not be removed any more. Waits
    /// for a move that has begun, not for a transfer.
    pub(crate) fn keep(&self, id: &str) {
        let removable = lock(&self.shared.removable).remove(id);
        if let Some(removable) = removable {
            removable.revoke();
        }
    }

    /// As [`keep`](Self::keep), for all accounts.
    pub(crate) fn keep_all(&self) {
        let all = std::mem::take(&mut *lock(&self.shared.removable));
        all.values().for_each(|removable| removable.revoke());
    }

    /// Starts the thread that syncs a drive, until the alarm is stopped.
    fn start_worker(&self, served: &Arc<Served>, schedule: Schedule) -> io::Result<Arc<Alarm>> {
        let alarm = Arc::<Alarm>::default();
        let (shared, emitter) = (self.shared.clone(), self.emitter.clone());
        let changed_alarm = Arc::downgrade(&alarm);
        alarm.on_change(move || {
            if let Some(alarm) = changed_alarm.upgrade() {
                alarm.status_changed();
            }
        });
        let (served, stopped_by) = (served.clone(), alarm.clone());
        std::thread::Builder::new()
            .name("clouddrive-sync".into())
            .spawn(move || keep_syncing(&shared, &served, &emitter, &stopped_by, schedule))?;
        Ok(alarm)
    }
}

struct CloudDrive(Arc<Shared>, recent::Remember);

impl CloudDrive {
    /// Runs `work` on the drive holding `path`, with its signals, off the
    /// D-Bus thread: it reads files and may wait for the network.
    async fn on_drive<R: Send + 'static>(
        &self,
        path: String,
        emitter: SignalEmitter<'_>,
        work: impl FnOnce(&Drive, &str, Sink) -> Result<R, DriveError> + Send + 'static,
    ) -> Result<R, Error> {
        self.on_found(move |shared| shared.find(&path), emitter, work)
            .await
    }

    /// As `on_drive`, for the drive and path that `find` gives.
    async fn on_found<R: Send + 'static>(
        &self,
        find: impl FnOnce(&Shared) -> Option<(Arc<Served>, String)> + Send + 'static,
        emitter: SignalEmitter<'_>,
        work: impl FnOnce(&Drive, &str, Sink) -> Result<R, DriveError> + Send + 'static,
    ) -> Result<R, Error> {
        let shared = self.0.clone();
        let emitter = emitter.into_owned();
        let result = blocking::unblock(move || {
            let (served, relative) = find(&shared).ok_or(DriveError::InvalidPath)?;
            shared.signalling(&served, &emitter, |drive, sink| {
                work(drive, &relative, sink)
            })
        });
        Ok(result.await?)
    }

    /// Every `Request…`: refuses what breaks a rule or comes too soon, asks
    /// the person about the rest (ADR 0020), and after a yes reads again what
    /// the dialog showed. Only a test can [turn sending
    /// off](Confirmation::send_share_changes); then nothing is sent that
    /// changes a share, and this is always an error.
    async fn confirm(
        &self,
        path: String,
        header: Header<'_>,
        emitter: SignalEmitter<'_>,
        request: impl FnOnce(&Drive, &str) -> Result<Asked, DriveError> + Send + 'static,
    ) -> Result<(), Error> {
        // Until everything that the request leads to has ended.
        let _turn = self.0.confirmations.begin()?;
        let (served, relative) = self.0.find(&path).ok_or(DriveError::InvalidPath)?;
        let folder = served.clone();
        let connection = emitter.connection().clone();
        let found = (served, relative);
        let again = found.clone();
        let find = move |_: &Shared| Some(found);
        let asked = self
            .on_found(find, emitter.to_owned(), |drive, path, _| {
                request(drive, path)
            })
            .await?;
        let confirmations = &self.0.confirmations;
        if confirmations.sends() && asked.changes_link_to_edit() {
            return Err(DriveError::UnsupportedShare.into());
        }
        let values = asked.values(&folder.folder.name)?;
        let text = "nobody can be asked to confirm the share change";
        let (Some(values), Some(caller)) = (values, header.sender()) else {
            return Err(Error::NoConfirmation(text.to_owned()));
        };
        let asking = confirmations.ask(&connection, caller.to_owned(), &folder.closed, values);
        let prompter = asking.await?;
        // A yes. The turn is held until what follows has ended.
        let asked = Arc::new(asked);
        let (drive_name, shown) = (folder.folder.name.clone(), asked.clone());
        let recheck =
            move |drive: &Drive, _: &str, _: Sink| drive.recheck_share_request(&shown, &drive_name);
        let before = self.on_the_drive(&again, &emitter, recheck).await?;
        if !confirmations.sends() {
            // Only a test turns sending off.
            return Err(Error::NoConfirmation(
                "sending share changes is turned off".to_owned(),
            ));
        }
        let shown = asked.clone();
        let prepare = move |drive: &Drive, _: &str, _: Sink| drive.prepare_share(&shown, before);
        let prepared = self.on_the_drive(&again, &emitter, prepare).await?;
        let caller = caller.to_owned();
        if confirmations
            .abandoned(&connection, &caller, &folder.closed)
            .await
        {
            return Err(confirm::declined());
        }
        // From here on, neither the caller leaving nor the drive closing stops
        // anything.
        let send = move |drive: &Drive, _: &str, _: Sink| Ok(drive.send_share(prepared));
        let mut after = self.on_the_drive(&again, &emitter, send).await?;
        if let Some((id, link)) = after.link.take() {
            let shown = confirmations.show_link(&connection, &prompter, link.address());
            if !shown.await {
                let withdraw = move |drive: &Drive, _: &str, _: Sink| Ok(drive.withdraw_share(&id));
                after = self.on_the_drive(&again, &emitter, withdraw).await?;
            }
        }
        if after.warn {
            confirmations
                .warn(&connection, &prompter, asked.warning())
                .await;
        }
        match after.outcome {
            Outcome::Success => Ok(()),
            Outcome::Offline => Err(DriveError::from(EngineError::Offline).into()),
            Outcome::Failed => Err(Error::Failed("the share change failed".to_owned())),
            Outcome::CheckShare => Err(Error::CheckShare(
                "check the shares of the file on the server".to_owned(),
            )),
        }
    }

    /// As `on_found`, for a drive that was found before.
    async fn on_the_drive<R: Send + 'static>(
        &self,
        found: &(Arc<Served>, String),
        emitter: &SignalEmitter<'_>,
        work: impl FnOnce(&Drive, &str, Sink) -> Result<R, DriveError> + Send + 'static,
    ) -> Result<R, Error> {
        let found = found.clone();
        self.on_found(move |_| Some(found), emitter.to_owned(), work)
            .await
    }
}

/// `PinnedChanged` of the file at `path` in the folder. Blocks, so not for a
/// D-Bus thread.
fn emit_pinned(emitter: &SignalEmitter<'_>, folder: &Folder, path: &str, pinned: bool) {
    let path = format!("{}/{path}", folder.root);
    // Fails only when the bus is gone.
    let _ = zbus::block_on(CloudDrive::pinned_changed(emitter, &path, pinned));
}

async fn emit(emitter: &SignalEmitter<'_>, folder: &Folder, event: Event) -> zbus::Result<()> {
    let absolute = |path: String| format!("{}/{path}", folder.root);
    match event {
        Event::StateChanged { path, state } => {
            CloudDrive::item_state_changed(emitter, &absolute(path), wire(state)).await
        }
        Event::Conflict { path, copy } => {
            CloudDrive::conflict_created(emitter, &absolute(path), &absolute(copy)).await
        }
    }
}

#[zbus::interface(name = "org.tuna.CloudDrive1")]
impl CloudDrive {
    /// The cloud folders: (name, local path).
    async fn list_folders(&self) -> Vec<(String, String)> {
        let state = lock(&self.0.state);
        let folders = state.entries.iter().map(|entry| &entry.served.folder);
        folders
            .map(|folder| (folder.name.clone(), folder.root.clone()))
            .collect()
    }

    /// The GVfs URI of each drive's account, ending in `/`.
    async fn list_locations(&self) -> Vec<String> {
        let state = lock(&self.0.state);
        let folders = state.entries.iter().map(|entry| &entry.served.folder);
        folders
            .filter_map(|folder| Some(folder.location.as_ref()?.uri()))
            .collect()
    }

    /// `GetWebUrl` of the file at a GVfs URI below one of `ListLocations`. Any
    /// other URI is `InvalidPath`.
    async fn get_location_web_url(
        &self,
        uri: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<String, Error> {
        let find = move |shared: &Shared| shared.locate(&uri);
        self.on_found(find, emitter, |drive, path, _| drive.web_url(path))
            .await
    }

    /// The files of the folder `root` that are held because they may belong to
    /// another account, sorted, as its last completed sync found them. Empty
    /// before one.
    async fn list_held(&self, root: String) -> Result<Vec<String>, Error> {
        let served = self.0.folder(&root).ok_or(DriveError::InvalidPath)?;
        let held = served.folder.drive.held_files().unwrap_or_default();
        Ok(held.iter().map(|path| format!("{root}/{path}")).collect())
    }

    /// The held files belong to the account of the folder `root`: syncs them.
    /// `paths` must be those `ListHeld` returns, so that nobody accepts a list
    /// they were not shown.
    async fn accept_local_files(
        &self,
        root: String,
        paths: Vec<String>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        let shared = self.0.clone();
        let emitter = emitter.into_owned();
        let result = blocking::unblock(move || {
            let served = shared.folder(&root).ok_or(DriveError::InvalidPath)?;
            let relative: Option<Vec<String>> = paths
                .iter()
                .map(|path| served.folder.relative(path).map(str::to_owned))
                .collect();
            let relative = relative.ok_or(DriveError::HeldChanged)?;
            served.folder.drive.accept_held_files(&relative)?;
            shared.signal_held(&served, &emitter);
            shared.sync_soon(&served);
            Ok::<_, DriveError>(())
        });
        Ok(result.await?)
    }

    /// The files of the folder `root` that are not known to be on the server,
    /// sorted. Only for a folder that `RemoveFolder` can remove.
    async fn list_unsynced(&self, root: String) -> Result<Vec<String>, Error> {
        let shared = self.0.clone();
        blocking::unblock(move || removal::list(&shared, &root)).await
    }

    /// Moves the folder `root`, closed because its account was removed or has
    /// Files switched off, to the Trash. `unsynced` must be what
    /// `ListUnsynced` returns, so that nobody trashes files that are only here
    /// without having been told which.
    async fn remove_folder(&self, root: String, unsynced: Vec<String>) -> Result<(), Error> {
        let shared = self.0.clone();
        blocking::unblock(move || removal::remove(&shared, &root, unsynced)).await
    }

    /// The files of the open drives that were modified last, the newest first,
    /// at most 20 of each: (path, modified in Unix seconds). Most are not on
    /// this device. Downloads and changes nothing. Empty, and no server is
    /// asked, unless `org.gnome.desktop.privacy remember-recent-files` is on.
    async fn list_recent(&self) -> Vec<(String, i64)> {
        let (shared, remember) = (self.0.clone(), self.1.clone());
        blocking::unblock(move || recent::list(&shared, &remember)).await
    }

    /// `online-only`, `syncing`, `synced`, `web-only` or `error` of a file,
    /// and `folder` for a folder of the remote that is not on disk.
    async fn get_state(
        &self,
        path: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<String, Error> {
        self.on_drive(path, emitter, |drive, path, _| drive.state(path))
            .await
            .map(|state| wire(state).to_owned())
    }

    /// The `https` address of the file's page on the storage service. Never
    /// shares the file or logs the address.
    async fn get_web_url(
        &self,
        path: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<String, Error> {
        self.on_drive(path, emitter, |drive, path, _| drive.web_url(path))
            .await
    }

    /// The earlier versions of the file, the newest first, without the current
    /// one: (opaque id, modified in Unix seconds, size in bytes). Downloads and
    /// changes nothing.
    async fn list_versions(
        &self,
        path: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<Vec<(String, i64, u64)>, Error> {
        let versions = self
            .on_drive(path, emitter, |drive, path, _| drive.versions(path))
            .await?;
        let wire = |version: Version| (version.id, version.modified, version.size);
        Ok(versions.into_iter().map(wire).collect())
    }

    /// The shares of the file: (`person`, `group`, `public-link` or `other`,
    /// `view` or `edit`, the recipient's name or empty). Gives no link and
    /// changes nothing.
    async fn list_shares(
        &self,
        path: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<Vec<(String, String, String)>, Error> {
        let shares = self
            .on_drive(path, emitter, |drive, path, _| drive.shares(path))
            .await?;
        Ok(shares.into_iter().map(wire_share).collect())
    }

    /// People and groups of the server of the file's drive that match `query`:
    /// (`person` or `group`, id, display name), at most 20, exact matches
    /// first. Surrounding whitespace and invisible characters are
    /// dropped; the rest has at least 2 visible characters and no control characters. Changes nothing.
    async fn find_recipients(
        &self,
        path: String,
        query: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<Vec<(String, String, String)>, Error> {
        let found = self
            .on_drive(path, emitter, move |drive, path, _| {
                drive.recipients(path, &query)
            })
            .await?;
        let wire = |found: Recipient| {
            let kind = wire_kind(found.kind);
            (kind.to_owned(), found.id, found.name)
        };
        Ok(found.into_iter().map(wire).collect())
    }

    /// The shares of the file, to name one in a change: (id, kind, access,
    /// recipient's name, label, creator's display name, creation time in Unix
    /// seconds). An id is not a link token. Changes nothing.
    async fn list_share_ids(
        &self,
        path: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<Vec<(String, String, String, String, String, String, i64)>, Error> {
        let shares = self
            .on_drive(path, emitter, |drive, path, _| drive.share_ids(path))
            .await?;
        let wire = |listed: ListedShare| {
            let (kind, access, name) = wire_share(listed.share);
            let label = listed.label.unwrap_or_default();
            let (id, creator) = (listed.id, listed.creator);
            (id, kind, access, name, label, creator, listed.created)
        };
        Ok(shares.into_iter().map(wire).collect())
    }

    /// Asks for a new share: `person`, `group` or `public-link`, the
    /// recipient's id (empty for a link), and `view` or `edit`.
    async fn request_share(
        &self,
        path: String,
        kind: String,
        recipient: String,
        access: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.confirm(path, header, emitter, move |drive, path| {
            let kind = match kind.as_str() {
                "person" => ShareKind::Person,
                "group" => ShareKind::Group,
                "public-link" => ShareKind::PublicLink,
                _ => return Err(DriveError::InvalidRequest),
            };
            let request = ShareRequest::Add {
                kind,
                recipient: &recipient,
                access: wire_access(&access)?,
            };
            drive.check_share_request(path, request)
        })
        .await
    }

    /// Asks to make the share with this id `view` or `edit`.
    async fn request_share_change(
        &self,
        path: String,
        id: String,
        access: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.confirm(path, header, emitter, move |drive, path| {
            let access = wire_access(&access)?;
            drive.check_share_request(path, ShareRequest::Change { id: &id, access })
        })
        .await
    }

    /// Asks to remove the share with this id.
    async fn request_share_removal(
        &self,
        path: String,
        id: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.confirm(path, header, emitter, move |drive, path| {
            drive.check_share_request(path, ShareRequest::Remove { id: &id })
        })
        .await
    }

    /// Makes an earlier version, by its id from `ListVersions`, the file's
    /// content. Refuses a file with unsynced local changes, and leaves a
    /// placeholder one.
    async fn restore_version(
        &self,
        path: String,
        id: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.on_drive(path, emitter, move |drive, path, sink| {
            drive.restore_version(path, &id, sink)
        })
        .await
    }

    /// The files and folders of the open drives that are kept on this device,
    /// sorted.
    /// Reads only the records, so it answers during a transfer.
    async fn list_pinned(&self) -> Vec<String> {
        let state = lock(&self.0.state);
        let folders = state.entries.iter().map(|entry| &entry.served.folder);
        let mut pinned: Vec<String> = folders
            .flat_map(|folder| {
                let files = folder.drive.pinned().into_iter();
                files.map(|path| format!("{}/{path}", folder.root))
            })
            .collect();
        pinned.sort();
        pinned
    }

    /// Always keep on this device, a file or a folder below a root. Returns once
    /// the files are synced.
    async fn pin(
        &self,
        path: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.on_drive(path, emitter, Drive::pin).await
    }

    /// Drops the local content of a fully synced file, and its pin. Of a folder,
    /// that of each file below it, and the folder pins on, below and above it.
    async fn free_up_space(
        &self,
        path: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.on_drive(path, emitter, Drive::free_up_space).await
    }

    /// The state over all drives, the first that applies of `paused`, `error`,
    /// `offline`, `syncing` and `up-to-date`, and the number of files that are
    /// syncing or waiting for a sync. Answers during a transfer.
    async fn get_status(&self) -> (String, u32) {
        let (state, files) = self.0.overall();
        (wire_overall(state).to_owned(), files)
    }

    /// Pauses or resumes syncing on all drives, also those that come later,
    /// until the service ends. Does
    /// not wait for a transfer, and `Pin` and `FreeUpSpace` still work. The end
    /// of a pause starts a sync if the service syncs by itself. Resuming also
    /// overrides each automatic reason that applies now, until it ends.
    async fn set_paused(&self, paused: bool, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.0.set_user_pause(paused);
        let shared = self.0.clone();
        let emitter = emitter.into_owned();
        blocking::unblock(move || shared.signal_pause(&emitter)).await;
    }

    /// Why syncing is paused, the first that applies of `user`, `metered` and
    /// `power-saver`. Empty if it is not paused.
    async fn get_pause_reason(&self) -> String {
        wire_reason(lock(&self.0.state).pause.reason()).to_owned()
    }

    /// `GetPauseReason` would now return something else than before.
    #[zbus(signal)]
    async fn pause_reason_changed(emitter: &SignalEmitter<'_>, reason: &str) -> zbus::Result<()>;

    /// `GetStatus` would now return something else than before.
    #[zbus(signal)]
    async fn status_changed(
        emitter: &SignalEmitter<'_>,
        state: &str,
        files: u32,
    ) -> zbus::Result<()>;

    /// `ListHeld` of the folder with this root would now return something else
    /// than before.
    #[zbus(signal)]
    async fn held_files_changed(emitter: &SignalEmitter<'_>, root: &str) -> zbus::Result<()>;

    /// The folder with this root was closed because its account was removed or
    /// has Files switched off, and stays on disk. `files` is how many of its
    /// files are not known to be on the server, or -1 if that cannot be told.
    #[zbus(signal)]
    async fn unsynced_counted(
        emitter: &SignalEmitter<'_>,
        root: &str,
        files: i64,
    ) -> zbus::Result<()>;

    /// The file or folder at `path` is now kept on this device, or no longer is.
    #[zbus(signal)]
    async fn pinned_changed(
        emitter: &SignalEmitter<'_>,
        path: &str,
        pinned: bool,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn item_state_changed(
        emitter: &SignalEmitter<'_>,
        path: &str,
        state: &str,
    ) -> zbus::Result<()>;

    /// Two versions are kept: `path` has the remote version, or the later of
    /// two local saves, and `copy` the other.
    #[zbus(signal)]
    async fn conflict_created(
        emitter: &SignalEmitter<'_>,
        path: &str,
        copy: &str,
    ) -> zbus::Result<()>;
}

/// Adds the service to a connection being built. The object is served before
/// the name is requested, so no caller finds the name without it. Starts no
/// sync: [`start_syncing`] does. Pauses only when told to:
/// [`follow_conditions`] changes that.
pub fn serve(builder: Builder<'_>, folders: Vec<Folder>) -> Builder<'_> {
    serve_with_privacy(builder, folders, Arc::new(recent::remember_setting))
}

/// [`serve`], with other ways to check the compositor and the prompter and to
/// tell the time, which only tests choose.
pub fn serve_with_confirmation(
    builder: Builder<'_>,
    folders: Vec<Folder>,
    confirmation: Confirmation,
) -> Builder<'_> {
    let remember = Arc::new(recent::remember_setting);
    serve_over(builder, folders, remember, confirmation)
}

/// [`serve`], with another way to tell whether the person lets the desktop
/// remember recent files, which `ListRecent` asks each time.
pub fn serve_with_privacy<'a>(
    builder: Builder<'a>,
    folders: Vec<Folder>,
    remember: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Builder<'a> {
    serve_over(builder, folders, remember, Confirmation::default())
}

fn serve_over<'a>(
    builder: Builder<'a>,
    folders: Vec<Folder>,
    remember: Arc<dyn Fn() -> bool + Send + Sync>,
    confirmation: Confirmation,
) -> Builder<'a> {
    let shared = Arc::new(Shared::new(folders, confirmation));
    builder
        .serve_at(search::PATH, search::SearchProvider(shared.clone()))
        .serve_at(PATH, CloudDrive(shared, remember))
        .name(NAME)
}

/// Syncing of the drives of a service by itself. Dropping it ends the waits
/// and starts no further sync. It does not wait for a sync that is running,
/// which finishes and keeps its drive and the connection until then.
#[must_use = "dropping it stops syncing"]
pub struct Syncing {
    /// Weak, so that it does not keep the drives after the connection closed.
    shared: Weak<Shared>,
    run: Arc<()>,
}

impl Drop for Syncing {
    fn drop(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let mut state = lock(&shared.state);
        let in_force = |(run, _): &mut (Arc<()>, Schedule)| Arc::ptr_eq(run, &self.run);
        // If another call has replaced this one, these workers are stopped.
        if state.syncing.take_if(in_force).is_some() {
            stop_workers(&mut state);
        }
    }
}

fn stop_workers(state: &mut State) {
    for entry in &mut state.entries {
        if let Some(alarm) = entry.alarm.take() {
            alarm.stop();
        }
    }
}

/// Syncs the drives that `connection` [serves](serve): each at once, and again
/// after each delay of the `schedule`, or sooner after a local change, until
/// the result is dropped or the connection closes. Each drive has a thread of its own, so a slow one does
/// not delay the others, and one that is added later gets its own too. While
/// paused no sync starts, and the end of the pause starts one. A second call
/// replaces the first.
///
/// The threads keep the connection open, so drop the result before
/// [`Connection::graceful_shutdown`], which would wait for them.
pub async fn start_syncing(connection: &Connection, schedule: Schedule) -> zbus::Result<Syncing> {
    let service = Service::on(connection).await?;
    let run = Arc::new(());
    // Made first: if a thread cannot start, its drop stops the others. That is
    // after `state`, which is declared later, is unlocked.
    let syncing = Syncing {
        shared: Arc::downgrade(&service.shared),
        run: run.clone(),
    };
    let mut state = lock(&service.shared.state);
    stop_workers(&mut state);
    state.syncing = Some((run, schedule));
    for entry in &mut state.entries {
        entry.alarm = Some(service.start_worker(&entry.served, schedule)?);
    }
    drop(state);
    Ok(syncing)
}

/// The thread of one drive. Logs nothing: what failed is in the states, and a
/// path or an error text may be private.
fn keep_syncing(
    shared: &Shared,
    served: &Served,
    emitter: &SignalEmitter<'_>,
    alarm: &Arc<Alarm>,
    schedule: Schedule,
) {
    let drive = &served.folder.drive;
    let mut closed = pin!(emitter.connection().closed());
    let waker = Waker::from(alarm.clone());
    let mut delay = Duration::ZERO;
    // `None` is never, for a delay beyond what the clock can tell.
    let mut due = Some(Instant::now());
    // Before this, changes do not start a sync of the files they name.
    let mut earliest = due;
    // Before this, an unknown change does not start a sync of the whole drive.
    let mut rest_until = due;
    // Changes are left in the alarm until a deferred whole-drive sync is due.
    let mut deferred = false;
    // Before the first sync, which so finds what was there before.
    crate::watch::start(drive.content_folder(), alarm);
    loop {
        // Also asks to be woken when it closes.
        if closed
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_ready()
        {
            break;
        }
        // The end of a pause wakes, so there is nothing to wait for before.
        let running = !drive.paused();
        let quiet = if deferred {
            None
        } else {
            earliest.filter(|_| running).map(|earliest| Quiet {
                period: schedule.quiet,
                earliest,
            })
        };
        match alarm.wait(due.filter(|_| running), quiet) {
            Woken::Stopped => break,
            Woken::Watched => continue,
            Woken::Resumed => {
                deferred = false;
                delay = Duration::ZERO;
                due = Some(Instant::now());
            }
            Woken::Changed => {}
            Woken::StatusChanged => {
                shared.signal_status(emitter);
                continue;
            }
            Woken::Due => deferred = false,
        }
        if drive.paused() {
            continue;
        }
        let (changes, generation) = alarm.snapshot();
        let timed = due.is_some_and(|due| due <= Instant::now());
        let files = || changes.files.iter().map(|path| path.as_str());
        // A file that is held is not uploaded, but a sync of the drive tells
        // that it is: the list of held files and its signal are that sync's.
        if !timed && !changes.unknown && !drive.holds_changed(files()) {
            if !drive.has_changes(files()) {
                if alarm.take_changes_at(generation).is_some() {
                    shared.signal_status(emitter);
                }
                continue;
            }
            // The files that were saved, and nothing else, so that it does not
            // wait for the rest that the whole drive needs.
            if alarm.take_changes_at(generation).is_none() {
                continue;
            }
            let started = Instant::now();
            let result = shared.signalling(served, emitter, |drive, sink| {
                drive.sync_changed(files(), sink)
            });
            let ended = Instant::now();
            if result.map_or(true, |report| !report.failed.is_empty()) {
                // The next sync of the drive tries again, but not at once, and
                // the change stays visible as waiting until then.
                alarm.changed(changes.files.iter().cloned());
                delay = schedule.delay(delay, ended - started, true);
                let retry = ended.checked_add(delay);
                due = retry.map_or(due, |retry| Some(due.map_or(retry, |due| due.min(retry))));
                earliest = ended.checked_add(schedule.quiet_after(delay, true));
            }
            continue;
        }
        if !timed && rest_until.is_some_and(|until| Instant::now() < until) {
            // It is too soon after the last: the timer does it. The changes
            // stay in the alarm, so the status keeps counting them.
            deferred = true;
            due = rest_until;
            continue;
        }
        if alarm.take_changes_at(generation).is_none() {
            continue;
        }
        let started = Instant::now();
        let result = shared.signalling(served, emitter, |drive, sink| drive.sync(sink));
        let ended = Instant::now();
        let failed = result.map_or(true, |report| !report.failed.is_empty());
        delay = schedule.delay(delay, ended - started, failed);
        due = ended.checked_add(delay);
        earliest = ended.checked_add(schedule.quiet_after(delay, failed));
        rest_until = ended.checked_add(schedule.rest(delay, ended - started, failed));
    }
    // Ends the watch too.
    alarm.stop();
}

/// Automatic pausing of a service. Dropping it stops following the conditions
/// and, without waiting for it, ends the pauses they caused.
#[must_use = "dropping it stops following the conditions"]
pub struct Following(Arc<Alarm>);

impl Drop for Following {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Pauses the drives that `connection` [serves](serve) while the connection to
/// the network is metered or power-saver mode is on, until the result is dropped
/// or either bus connection closes. `system` is the bus with NetworkManager and
/// the power profiles service: the system bus, except in tests. Neither is
/// started, and one that is absent or does not answer pauses nothing. A second
/// call replaces the first.
///
/// Returns only after the first read, which takes a few seconds at most. Call it
/// before [`start_syncing`], so that the first sync does not run on a metered
/// connection.
///
/// A thread keeps both connections open, so drop the result before
/// [`Connection::graceful_shutdown`], which would wait for it.
pub async fn follow_conditions(
    connection: &Connection,
    system: &Connection,
) -> zbus::Result<Following> {
    let Service { shared, emitter } = Service::on(connection).await?;
    let watch = Watch::new(system).await?;
    let following = Following(Arc::default());
    let (alarm, system) = (following.0.clone(), system.clone());
    let (applied, first) = mpsc::channel();
    std::thread::Builder::new()
        .name("clouddrive-conditions".into())
        .spawn(move || keep_following(&shared, &emitter, &system, watch, &alarm, applied))?;
    // Ends with an error, as nothing is sent: the thread lets go of its end.
    blocking::unblock(move || first.recv().ok()).await;
    Ok(following)
}

/// The thread of [`follow_conditions`]. Drops `applied` once the first
/// conditions apply.
fn keep_following(
    shared: &Shared,
    emitter: &SignalEmitter<'_>,
    system: &Connection,
    mut watch: Watch,
    alarm: &Arc<Alarm>,
    applied: mpsc::Sender<()>,
) {
    watch.read(alarm);
    shared.set_follower(alarm);
    shared.set_conditions(alarm, watch.conditions());
    shared.signal_pause(emitter);
    drop(applied);

    let mut closed = pin!(emitter.connection().closed());
    let mut system_closed = pin!(system.closed());
    let waker = Waker::from(alarm.clone());
    loop {
        let mut context = Context::from_waker(&waker);
        if closed.as_mut().poll(&mut context).is_ready() {
            // Not the end of a pause: it would start a last sync.
            return;
        }
        if system_closed.as_mut().poll(&mut context).is_ready() {
            break;
        }
        if watch.step(alarm) {
            shared.set_conditions(alarm, watch.conditions());
            shared.signal_pause(emitter);
        } else if alarm.wait(None, None) == Woken::Stopped {
            break;
        }
    }
    shared.set_conditions(alarm, Conditions::default());
    shared.signal_pause(emitter);
}
