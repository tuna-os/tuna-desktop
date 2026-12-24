//! `org.tuna.CloudDrive1` over [`Drive`]s. The interface is unstable until a
//! real engine ships (ADR 0020). Paths are absolute local paths. Nothing here
//! returns or logs a credential, or an engine's own error text.
//!
//! [`serve`] only answers calls. [`start_syncing`] makes the service sync its
//! drives by itself, and [`follow_conditions`] makes it pause by itself.

use std::future::Future;
use std::pin::pin;
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use zbus::connection::Builder;
use zbus::object_server::SignalEmitter;
use zbus::Connection;

use crate::conditions::Watch;
use crate::drive::{Drive, DriveError, Event, ItemState, Overall, Sink};
use crate::engine::{EngineError, Version};
use crate::pause::{Conditions, Pause, Reason};
use crate::schedule::{Alarm, Schedule, Woken};

pub const NAME: &str = "org.tuna.CloudDrive";
pub const PATH: &str = "/org/tuna/CloudDrive";
pub const INTERFACE: &str = "org.tuna.CloudDrive1";

/// A drive and the name people know it by, such as `OneDrive`.
pub struct Folder {
    name: String,
    root: String,
    drive: Drive,
}

impl Folder {
    pub fn new(name: impl Into<String>, drive: Drive) -> Self {
        Self {
            name: name.into(),
            root: drive.root().to_string_lossy().into_owned(),
            drive,
        }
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
    WebOnly(String),
    Offline(String),
    Failed(String),
}

impl From<DriveError> for Error {
    fn from(error: DriveError) -> Self {
        let text = error.to_string();
        match error {
            DriveError::InvalidPath => Self::InvalidPath(text),
            DriveError::NotFound => Self::NotFound(text),
            DriveError::Unsynced => Self::UnsyncedChanges(text),
            DriveError::NoWebUrl => Self::NoWebUrl(text),
            DriveError::NoVersions => Self::NoVersions(text),
            DriveError::WebOnly => Self::WebOnly(text),
            DriveError::Engine(EngineError::Offline) => Self::Offline(text),
            DriveError::Held | DriveError::Engine(_) | DriveError::Local(_) => Self::Failed(text),
        }
    }
}

fn wire(state: ItemState) -> &'static str {
    match state {
        ItemState::OnlineOnly => "online-only",
        ItemState::Syncing => "syncing",
        ItemState::Synced => "synced",
        ItemState::WebOnly => "web-only",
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

/// The state over all drives, and how many files are syncing or waiting.
type Status = (Overall, u32);

struct Shared {
    folders: Vec<Folder>,
    /// The last one signalled, at first the one the service started with.
    /// Locked from reading the status until its signal is sent, so that the
    /// last signal is always the current status.
    signalled: Mutex<Status>,
    /// The same for the reason of the pause. At first there is none.
    signalled_reason: Mutex<Option<Reason>>,
    /// Never locked while waiting for the bus or a drive.
    pausing: Mutex<Pausing>,
}

/// The pause, and what it acts on beside the drives. Under one lock, so that a
/// call and a change of the conditions apply one after the other.
#[derive(Default)]
struct Pausing {
    pause: Pause,
    /// Those of the workers that sync the drives, in the order of `folders`.
    /// Empty until [`start_syncing`].
    alarms: Vec<Arc<Alarm>>,
    /// That of the thread whose conditions count, if [`follow_conditions`]
    /// started one.
    follower: Option<Arc<Alarm>>,
}

impl Shared {
    fn new(folders: Vec<Folder>) -> Self {
        let signalled = Mutex::new(overall(&folders));
        Self {
            folders,
            signalled,
            signalled_reason: Mutex::default(),
            pausing: Mutex::default(),
        }
    }

    fn pausing(&self) -> MutexGuard<'_, Pausing> {
        self.pausing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pauses or resumes the drives as `pausing` now says. The end of a pause
    /// wakes each worker, and one reason after another does not.
    fn apply_pause(&self, pausing: &Pausing) {
        let paused = pausing.pause.reason().is_some();
        for (index, folder) in self.folders.iter().enumerate() {
            let resumed = folder.drive.paused() && !paused;
            folder.drive.set_paused(paused);
            if let Some(alarm) = pausing.alarms.get(index).filter(|_| resumed) {
                alarm.resume();
            }
        }
    }

    fn set_user_pause(&self, paused: bool) {
        let mut pausing = self.pausing();
        pausing.pause.set_user(paused);
        self.apply_pause(&pausing);
    }

    /// Lets the conditions of the thread with this alarm count from now on, and
    /// stops the one before.
    fn set_follower(&self, alarm: &Arc<Alarm>) {
        if let Some(replaced) = self.pausing().follower.replace(alarm.clone()) {
            replaced.stop();
        }
    }

    /// Does nothing if another thread has replaced the one with this alarm.
    fn set_conditions(&self, alarm: &Arc<Alarm>, conditions: Conditions) {
        let mut pausing = self.pausing();
        let follower = pausing.follower.as_ref();
        if follower.is_some_and(|follower| Arc::ptr_eq(follower, alarm)) {
            pausing.pause.set_conditions(conditions);
            self.apply_pause(&pausing);
        }
    }

    /// Runs `work` on a drive. Signals its events, and the overall status
    /// after each of them and at the end: a file that is gone or a service
    /// that is offline changes it without an event. Blocks, so not for a D-Bus
    /// thread.
    fn signalling<R>(
        &self,
        folder: &Folder,
        emitter: &SignalEmitter<'_>,
        work: impl FnOnce(&Drive, Sink) -> R,
    ) -> R {
        let result = work(&folder.drive, &|event| {
            // Fails only when the bus is gone, and any caller with it.
            let _ = zbus::block_on(emit(emitter, folder, event));
            self.signal_status(emitter);
        });
        self.signal_status(emitter);
        result
    }

    /// Signals the status if it is not the last one signalled. Blocks, so not
    /// for a D-Bus thread.
    fn signal_status(&self, emitter: &SignalEmitter<'_>) {
        let mut signalled = self
            .signalled
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let status = overall(&self.folders);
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
            let mut signalled = self
                .signalled_reason
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let reason = self.pausing().pause.reason();
            if std::mem::replace(&mut *signalled, reason) != reason {
                let signal = CloudDrive::pause_reason_changed(emitter, wire_reason(reason));
                // Fails only when the bus is gone.
                let _ = zbus::block_on(signal);
            }
        }
        self.signal_status(emitter);
    }
}

fn overall(folders: &[Folder]) -> Status {
    let each = folders.iter().map(|folder| folder.drive.status());
    let (state, files) = each.fold((Overall::UpToDate, 0_usize), |(state, files), drive| {
        (state.min(drive.state), files + drive.files)
    });
    (state, files.try_into().unwrap_or(u32::MAX))
}

struct CloudDrive(Arc<Shared>);

impl CloudDrive {
    /// Runs `work` on the drive holding `path`, with its signals, off the
    /// D-Bus thread: it reads files and may wait for the network.
    async fn on_drive<R: Send + 'static>(
        &self,
        path: String,
        emitter: SignalEmitter<'_>,
        work: impl FnOnce(&Drive, &str, Sink) -> Result<R, DriveError> + Send + 'static,
    ) -> Result<R, Error> {
        let shared = self.0.clone();
        let emitter = emitter.into_owned();
        let result = blocking::unblock(move || {
            let (folder, relative) = shared
                .folders
                .iter()
                .find_map(|folder| Some((folder, folder.relative(&path)?)))
                .ok_or(DriveError::InvalidPath)?;
            shared.signalling(folder, &emitter, |drive, sink| work(drive, relative, sink))
        });
        Ok(result.await?)
    }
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
        self.0
            .folders
            .iter()
            .map(|folder| (folder.name.clone(), folder.root.clone()))
            .collect()
    }

    /// `online-only`, `syncing`, `synced`, `web-only` or `error`.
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

    /// Always keep on this device. Returns once the file is synced.
    async fn pin(
        &self,
        path: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.on_drive(path, emitter, Drive::pin).await
    }

    /// Drops the local content of a fully synced file, and its pin.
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
        let (state, files) = overall(&self.0.folders);
        (wire_overall(state).to_owned(), files)
    }

    /// Pauses or resumes syncing on all drives, until the service ends. Does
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
        wire_reason(self.0.pausing().pause.reason()).to_owned()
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
    let shared = Arc::new(Shared::new(folders));
    builder.serve_at(PATH, CloudDrive(shared)).name(NAME)
}

/// Syncing of the drives of a service by itself. Dropping it ends the waits
/// and starts no further sync. It does not wait for a sync that is running,
/// which finishes and keeps its drive and the connection until then.
#[must_use = "dropping it stops syncing"]
pub struct Syncing {
    alarms: Vec<Arc<Alarm>>,
}

impl Drop for Syncing {
    fn drop(&mut self) {
        for alarm in &self.alarms {
            alarm.stop();
        }
    }
}

/// Syncs the drives that `connection` [serves](serve): each at once, and again
/// after each delay of the `schedule`, until the result is dropped or the
/// connection closes. Each drive has a thread of its own, so a slow one does
/// not delay the others. While paused no sync starts, and the end of the pause
/// starts one. A second call replaces the first.
///
/// The threads keep the connection open, so drop the result before
/// [`Connection::graceful_shutdown`], which would wait for them.
pub async fn start_syncing(connection: &Connection, schedule: Schedule) -> zbus::Result<Syncing> {
    let service = connection
        .object_server()
        .interface::<_, CloudDrive>(PATH)
        .await?;
    let shared = service.get().await.0.clone();
    let emitter = SignalEmitter::new(connection, PATH)?.into_owned();
    let alarms: Vec<Arc<Alarm>> = shared.folders.iter().map(|_| Arc::default()).collect();
    for replaced in std::mem::replace(&mut shared.pausing().alarms, alarms.clone()) {
        replaced.stop();
    }
    // Made first: if a thread cannot start, its drop stops the others.
    let syncing = Syncing { alarms };
    for (index, alarm) in syncing.alarms.iter().enumerate() {
        let (shared, emitter, alarm) = (shared.clone(), emitter.clone(), alarm.clone());
        std::thread::Builder::new()
            .name("clouddrive-sync".into())
            .spawn(move || {
                keep_syncing(&shared, &shared.folders[index], &emitter, &alarm, schedule)
            })?;
    }
    Ok(syncing)
}

/// The thread of one drive. Logs nothing: what failed is in the states, and a
/// path or an error text may be private.
fn keep_syncing(
    shared: &Shared,
    folder: &Folder,
    emitter: &SignalEmitter<'_>,
    alarm: &Arc<Alarm>,
    schedule: Schedule,
) {
    let mut closed = pin!(emitter.connection().closed());
    let waker = Waker::from(alarm.clone());
    let mut delay = Duration::ZERO;
    // `None` is never, for a delay beyond what the clock can tell.
    let mut due = Some(Instant::now());
    loop {
        // Also asks to be woken when it closes.
        if closed
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_ready()
        {
            return;
        }
        // The end of a pause wakes, so there is nothing to wait for before.
        match alarm.wait(due.filter(|_| !folder.drive.paused())) {
            Woken::Stopped => return,
            Woken::Connection => continue,
            Woken::Resumed => {
                delay = Duration::ZERO;
                due = Some(Instant::now());
            }
            Woken::Due => {}
        }
        if folder.drive.paused() {
            continue;
        }
        let started = Instant::now();
        let result = shared.signalling(folder, emitter, |drive, sink| drive.sync(sink));
        let ended = Instant::now();
        let failed = result.map_or(true, |report| !report.failed.is_empty());
        delay = schedule.delay(delay, ended - started, failed);
        due = ended.checked_add(delay);
    }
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
    let service = connection
        .object_server()
        .interface::<_, CloudDrive>(PATH)
        .await?;
    let shared = service.get().await.0.clone();
    let emitter = SignalEmitter::new(connection, PATH)?.into_owned();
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
        } else if alarm.wait(None) == Woken::Stopped {
            break;
        }
    }
    shared.set_conditions(alarm, Conditions::default());
    shared.signal_pause(emitter);
}
