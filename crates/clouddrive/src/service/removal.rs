//! The removal of the folder of an account that is gone: it goes to the Trash,
//! and only with the unsynced files that the caller was told of.

use std::io;
use std::sync::{Arc, Mutex};

use super::{lock, Error, Served, Shared};

/// Moves the folder at this root to the Trash and forgets whose it was. An
/// error means that nothing was moved or forgotten; `Ok(false)` that the folder
/// is in the Trash but could not be forgotten.
pub(crate) type Take = Box<dyn Fn(&str) -> io::Result<bool> + Send + Sync>;

/// A closed folder that may be removed.
pub(crate) struct Removable {
    root: String,
    /// `None` once it may not be removed any more. Locked while the folder is
    /// moved, so that revoking waits for that.
    served: Mutex<Option<Arc<Served>>>,
    take: Take,
}

impl Removable {
    pub(super) fn new(served: Arc<Served>, take: Take) -> Self {
        Self {
            root: served.folder.root.clone(),
            served: Mutex::new(Some(served)),
            take,
        }
    }

    /// Also lets go of the drive, so that another may have the folder.
    pub(super) fn revoke(&self) {
        lock(&self.served).take();
    }
}

fn not_removable() -> Error {
    Error::InvalidPath("not a folder that can be removed".into())
}

fn busy() -> Error {
    Error::Failed("an open file still uses the mount of the folder".into())
}

fn unknown() -> Error {
    Error::Failed("cannot tell which files are not synced".into())
}

fn find(shared: &Shared, root: &str) -> Result<(Arc<Removable>, Arc<Served>), Error> {
    let all = lock(&shared.removable);
    let found = all.values().find(|removable| removable.root == root);
    let removable = found.cloned().ok_or_else(not_removable)?;
    drop(all);
    let served = lock(&removable.served).clone();
    Ok((removable, served.ok_or_else(not_removable)?))
}

fn absolute(root: &str, paths: Vec<String>) -> Vec<String> {
    let paths = paths.into_iter();
    paths.map(|path| format!("{root}/{path}")).collect()
}

/// Waits for the drive's running operation.
pub(super) fn list(shared: &Shared, root: &str) -> Result<Vec<String>, Error> {
    let (removable, served) = find(shared, root)?;
    let mut listed = None;
    // An error, so that the drive goes on as it was.
    let _ = served.folder.drive.retire(|unsynced| {
        listed = unsynced;
        Err(())
    });
    if lock(&removable.served).is_none() {
        return Err(not_removable());
    }
    Ok(absolute(root, listed.ok_or_else(unknown)?))
}

/// Waits for the drive's running operation.
pub(super) fn remove(shared: &Shared, root: &str, mut listed: Vec<String>) -> Result<(), Error> {
    if lock(&shared.mounted).contains(root) {
        return Err(Error::Failed(
            "a folder with online-only files cannot be removed yet".into(),
        ));
    }
    let (removable, served) = find(shared, root)?;
    // A program may go on writing into the folder, and so into the Trash.
    if served.mount_is_active() {
        return Err(busy());
    }
    listed.sort();
    let mut forgotten = true;
    served.folder.drive.retire(|unsynced| {
        let mut may = lock(&removable.served);
        if may.is_none() {
            return Err(not_removable());
        }
        // Again: the drive's operation may have taken long.
        if lock(&shared.mounted).contains(root) || served.mount_is_active() {
            return Err(busy());
        }
        let mut unsynced = absolute(root, unsynced.ok_or_else(unknown)?);
        unsynced.sort();
        if listed != unsynced {
            return Err(Error::UnsyncedChanged(
                "these are not the files that are not synced".into(),
            ));
        }
        forgotten = (removable.take)(root)
            .map_err(|_| Error::Failed("the folder could not be moved to the Trash".into()))?;
        may.take();
        Ok(())
    })?;
    lock(&shared.removable).retain(|_, other| !Arc::ptr_eq(other, &removable));
    if forgotten {
        Ok(())
    } else {
        Err(Error::Failed(
            "the folder is in the Trash, but its account is still remembered".into(),
        ))
    }
}
