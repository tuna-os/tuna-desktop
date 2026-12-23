//! `org.tuna.CloudDrive1` over [`Drive`]s. The interface is unstable until a
//! real engine ships (ADR 0020). Paths are absolute local paths. Nothing here
//! returns or logs a credential, or an engine's own error text.

use std::sync::Arc;

use zbus::connection::Builder;
use zbus::object_server::SignalEmitter;

use crate::drive::{Drive, DriveError, Event, ItemState, Sink};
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

struct CloudDrive {
    folders: Arc<Vec<Folder>>,
}

impl CloudDrive {
    /// Runs `work` on the drive holding `path`, off the D-Bus thread: it
    /// reads files and may wait for the network.
    async fn on_drive<R: Send + 'static>(
        &self,
        path: String,
        emitter: Option<SignalEmitter<'_>>,
        work: impl FnOnce(&Drive, &str, Sink) -> Result<R, DriveError> + Send + 'static,
    ) -> Result<R, Error> {
        let folders = self.folders.clone();
        let emitter = emitter.map(SignalEmitter::into_owned);
        let result = blocking::unblock(move || {
            let (folder, relative) = folders
                .iter()
                .find_map(|folder| Some((folder, folder.relative(&path)?)))
                .ok_or(DriveError::InvalidPath)?;
            work(&folder.drive, relative, &|event| {
                if let Some(emitter) = &emitter {
                    // Fails only when the bus is gone, and the caller with it.
                    let _ = zbus::block_on(emit(emitter, folder, event));
                }
            })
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
        self.folders
            .iter()
            .map(|folder| (folder.name.clone(), folder.root.clone()))
            .collect()
    }

    /// `online-only`, `syncing`, `synced`, `web-only` or `error`.
    async fn get_state(&self, path: String) -> Result<String, Error> {
        self.on_drive(path, None, |drive, path, _| drive.state(path))
            .await
            .map(|state| wire(state).to_owned())
    }

    /// The `https` address of the file's page on the storage service. Never
    /// shares the file or logs the address.
    async fn get_web_url(&self, path: String) -> Result<String, Error> {
        self.on_drive(path, None, |drive, path, _| drive.web_url(path))
            .await
    }

    /// Always keep on this device. Returns once the file is synced.
    async fn pin(
        &self,
        path: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.on_drive(path, Some(emitter), Drive::pin).await
    }

    /// Drops the local content of a fully synced file, and its pin.
    async fn free_up_space(
        &self,
        path: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), Error> {
        self.on_drive(path, Some(emitter), Drive::free_up_space)
            .await
    }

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
    let folders = Arc::new(folders);
    builder.serve_at(PATH, CloudDrive { folders }).name(NAME)
}
