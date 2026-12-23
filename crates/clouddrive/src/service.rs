//! `org.tuna.CloudDrive1` over [`Drive`]s. The interface is unstable until a
//! real engine ships (ADR 0020). Paths are absolute local paths. Nothing here
//! returns or logs a credential, or an engine's own error text.

use std::sync::{Arc, Mutex, PoisonError};

use zbus::connection::Builder;
use zbus::object_server::SignalEmitter;

use crate::drive::{Drive, DriveError, Event, ItemState, Overall, Sink};
use crate::engine::EngineError;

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

/// The state over all drives, and how many files are syncing or waiting.
type Status = (Overall, u32);

struct Shared {
    folders: Vec<Folder>,
    /// The last one signalled, at first the one the service started with.
    /// Locked from reading the status until its signal is sent, so that the
    /// last signal is always the current status.
    signalled: Mutex<Status>,
}

impl Shared {
    fn new(folders: Vec<Folder>) -> Self {
        let signalled = Mutex::new(overall(&folders));
        Self { folders, signalled }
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
    /// Runs `work` on the drive holding `path`, off the D-Bus thread: it
    /// reads files and may wait for the network. Signals its events, and the
    /// overall status after each of them and at the end: a file that is gone
    /// or a service that is offline changes it without an event.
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
            let result = work(&folder.drive, relative, &|event| {
                // Fails only when the bus is gone, and the caller with it.
                let _ = zbus::block_on(emit(&emitter, folder, event));
                shared.signal_status(&emitter);
            });
            shared.signal_status(&emitter);
            result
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
    /// not wait for a transfer, and `Pin` and `FreeUpSpace` still work.
    async fn set_paused(&self, paused: bool, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        for folder in &self.0.folders {
            folder.drive.set_paused(paused);
        }
        let shared = self.0.clone();
        let emitter = emitter.into_owned();
        blocking::unblock(move || shared.signal_status(&emitter)).await;
    }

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
/// the name is requested, so no caller finds the name without it.
pub fn serve(builder: Builder<'_>, folders: Vec<Folder>) -> Builder<'_> {
    let shared = Arc::new(Shared::new(folders));
    builder.serve_at(PATH, CloudDrive(shared)).name(NAME)
}
