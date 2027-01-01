//! One local folder kept in step with an [`Engine`]. Knows nothing of D-Bus.
//!
//! The drive's [root](Drive::root) is the path that names it. Its files are in
//! its [content folder](Drive::content_folder), which is the root itself unless
//! [`Drive::with_content_folder`] set them apart, as a
//! [mount](crate::mount) at the root needs.
//!
//! Pins and bases are kept in a file ([`Drive::with_store`]), or only in memory
//! ([`Drive::new`]). A local file without a record is new: [`Drive::sync`]
//! finds and uploads it. If the remote has the name too, the two are compared
//! and, if they differ, the local one is kept as a conflict copy.
//!
//! A web-only item has a stand-in beside its path, `<name>.tuna-web`, which
//! opens its page. It is not a file of the drive: it is never uploaded.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustix::io::Errno;
use url::Url;

use crate::catalogue::NumberKind;
use crate::catalogue::{catalogue_file, is_below, Catalogue, Listed, Numbered};
pub use crate::catalogue::{CatalogueEntry, CatalogueKind};
use crate::engine::{
    Engine, EngineError, ItemKind, ListedShare, Recipient, Revision, Share, ShareKind, Version,
};
use crate::mount::shown_kind;
use crate::store::{Base, Entries, Entry, FolderPins, Store};
use crate::tree::{
    stand_in_digest, Digest, Exactly, Hashing, Held, Installed, RelPath, Removal, Tree, MAX_DEPTH,
};

/// How often one sync starts over because the remote changed under it.
const ATTEMPTS: usize = 4;
/// The longest id of a version, in bytes.
const MAX_VERSION_ID: usize = 1024;
/// The longest name of a share's recipient, in bytes.
const MAX_SHARE_NAME: usize = 1024;
/// How many recipients a search gives at most.
const MAX_RECIPIENTS: usize = 20;
/// The most digits of a share's id.
const MAX_SHARE_ID: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemState {
    /// A placeholder: no local content.
    OnlineOnly,
    /// Being transferred, or changed on one side and waiting for a sync.
    Syncing,
    /// The local content is the remote's.
    Synced,
    /// Has no bytes to download and opens only in the browser.
    WebOnly,
    /// The last sync failed for a reason other than being offline, or a local
    /// file is in the place of a web-only item.
    Error,
    /// A folder of the remote that is not on disk. No file can take its name.
    Folder,
}

/// The state of a whole drive. The first that applies is the drive's, and the
/// smallest of several drives' is that of all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Overall {
    /// [`Drive::set_paused`].
    Paused,
    /// A file failed, or the last listing of the remote did, for a reason
    /// other than being offline.
    Error,
    /// The last attempt to reach the storage service found it offline.
    Offline,
    /// Files are being transferred or wait for a sync.
    Syncing,
    UpToDate,
}

/// See [`Drive::status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub state: Overall,
    /// How many files are being transferred or wait for a sync, whatever the
    /// state.
    pub files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    StateChanged {
        path: String,
        state: ItemState,
    },
    /// Two versions are kept. Both sides changed, and `path` has the remote
    /// version and `copy` the local; or the file was saved again while its
    /// local content was being dropped, and `path` has the later save.
    Conflict {
        path: String,
        copy: String,
    },
}

/// A control character or a line or paragraph separator.
fn breaks_text(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

/// Unicode format (Cf) and default-ignorable characters, which reorder text or
/// are invisible. The same ranges as in the shell's share prompt.
fn is_invisible(c: char) -> bool {
    matches!(u32::from(c),
        0xAD | 0x34F | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2
        | 0x115F..=0x1160 | 0x17B4..=0x17B5 | 0x180B..=0x180F | 0x200B..=0x200F
        | 0x202A..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF
        | 0xFFA0 | 0xFFF0..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0000..=0xE0FFF)
}

/// The blocks of marks that accent a character.
fn is_combining_mark(c: char) -> bool {
    matches!(u32::from(c),
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// A link has no recipient, and what stands there may be a secret.
fn clear_link_name(share: &mut Share) {
    if share.kind == ShareKind::PublicLink {
        share.name = None;
    }
}

mod outcome;
pub(crate) use outcome::{ending, Outcome};
mod share;

pub(crate) use share::Asked;
pub use share::ShareRequest;

#[derive(Debug)]
pub enum DriveError {
    /// Not a path below the drive's root.
    InvalidPath,
    /// Neither side has the file.
    NotFound,
    /// The local content is not confirmed to be on the remote.
    Unsynced,
    /// The mount has the file open, so it may not be removed.
    Open,
    /// The local file may be another account's
    /// ([`Drive::local_files_held`]) and is not what the remote has.
    Held,
    /// The download may not start now ([`crate::guard`]).
    Limited,
    /// The files listed for [`Drive::accept_held_files`] are not the ones
    /// held, or those are not known yet.
    HeldChanged,
    /// The storage service has no web page for the file.
    NoWebUrl,
    /// The storage service offers no version history for the file.
    NoVersions,
    /// The storage service offers no sharing for the file.
    NoSharing,
    /// The server lists no such share of the file.
    NoShare,
    /// A share or recipient that cannot be named to the person, or that the
    /// account may not change (ADR 0020).
    UnsupportedShare,
    /// What the person was shown of a share request is no longer so.
    ShareChanged,
    /// The arguments of a share request make no sense.
    InvalidRequest,
    /// A search for recipients with a control character or line or paragraph
    /// separator, or of fewer than 2 visible characters.
    BadQuery,
    /// The item has no bytes and opens only in the browser.
    WebOnly,
    Local(io::Error),
    Engine(EngineError),
}

impl fmt::Display for DriveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath => f.write_str("not a path in a cloud drive"),
            Self::NotFound => f.write_str("no such file in the cloud drive"),
            Self::Unsynced => f.write_str("the file has changes that are not synced"),
            Self::Open => f.write_str("the file is open, so close it first"),
            Self::Held => f.write_str("the local file may belong to another account"),
            Self::Limited => f.write_str("too many downloads at once, so try again later"),
            Self::HeldChanged => f.write_str("these are not the held files"),
            Self::NoWebUrl => f.write_str("the file has no web address"),
            Self::NoVersions => f.write_str("the file has no version history"),
            Self::NoSharing => f.write_str("the file cannot be shared"),
            Self::NoShare => f.write_str("the file has no such share"),
            Self::UnsupportedShare => f.write_str("this share or recipient is not supported"),
            Self::ShareChanged => f.write_str("the file or share changed, so ask again"),
            Self::InvalidRequest => f.write_str("not a valid share request"),
            Self::BadQuery => f.write_str(
                "the search needs at least 2 visible characters and no control characters",
            ),
            Self::WebOnly => EngineError::WebOnly.fmt(f),
            Self::Local(error) => write!(f, "local file: {error}"),
            Self::Engine(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for DriveError {}

impl From<io::Error> for DriveError {
    fn from(error: io::Error) -> Self {
        Self::Local(error)
    }
}

impl From<EngineError> for DriveError {
    fn from(error: EngineError) -> Self {
        match error {
            EngineError::NotFound => Self::NotFound,
            EngineError::WebOnly => Self::WebOnly,
            EngineError::Local(error) => Self::Local(error),
            error => Self::Engine(error),
        }
    }
}

/// What [`Drive::sync`] could not do.
#[derive(Debug, Default)]
pub struct SyncReport {
    /// Remote names that are not safe to use as local ones.
    pub rejected: Vec<String>,
    pub failed: Vec<(String, DriveError)>,
    /// Local entries the scan for new files could not use. Paths are relative
    /// to the drive and as on disk: a name that is not UTF-8 is one reason.
    pub skipped: Vec<(PathBuf, io::Error)>,
    /// Local files left alone because of [`Drive::local_files_held`]: new
    /// ones, and those that are not what the remote has at their path.
    pub held: Vec<String>,
    /// The drive [is paused](Drive::set_paused), so files were left out:
    /// all of them, or those after the one the pause came during.
    pub paused: bool,
}

#[derive(Default, PartialEq)]
enum Activity {
    #[default]
    Idle,
    Transferring,
    Failed,
}

#[derive(Default)]
struct Record {
    pinned: bool,
    /// Freed by the person, so that no folder pin keeps it again.
    freed: bool,
    /// The remote revision last seen.
    remote: Option<Revision>,
    /// The remote has the item but no bytes for it, so also no revision.
    web_only: bool,
    base: Option<Base>,
    /// A conflict copy of a file of this account, still to be uploaded. With
    /// neither this nor a base, a local file is of unknown origin.
    copy: bool,
    activity: Activity,
    /// The local content and the remote revision of a held file that were last
    /// compared and differ.
    differs: Option<(Digest, Revision)>,
    /// The state last reported.
    reported: Option<ItemState>,
}

impl Record {
    fn state(&self, local: io::Result<Option<Digest>>) -> ItemState {
        match (&self.activity, local) {
            (Activity::Transferring, _) => ItemState::Syncing,
            (_, Ok(None)) if self.web_only => ItemState::WebOnly,
            (_, Ok(Some(_))) if self.web_only => ItemState::Error,
            (Activity::Failed, _) | (_, Err(_)) => ItemState::Error,
            (Activity::Idle, Ok(None)) => ItemState::OnlineOnly,
            (Activity::Idle, Ok(Some(digest))) => match &self.base {
                Some(base)
                    if base.digest == digest && self.remote.as_ref() == Some(&base.revision) =>
                {
                    ItemState::Synced
                }
                _ => ItemState::Syncing,
            },
        }
    }
}

/// What a listing told of a remote file.
enum Known {
    /// A file with bytes, at this revision.
    Revision(Revision),
    /// A file without bytes.
    WebOnly,
}

/// What the remote has now.
#[derive(Default)]
struct Listing {
    files: BTreeSet<RelPath>,
    folders: BTreeSet<RelPath>,
    /// Those of `files` that are web-only.
    web_only: BTreeSet<RelPath>,
    /// A folder went away while the listing ran, so it may lack items.
    partial: bool,
    /// The folders, and the files with bytes, with what is known of them.
    catalogued: BTreeMap<RelPath, Listed>,
    /// What the listing gave of each file, so that a sync need not ask for
    /// each one again.
    known: BTreeMap<RelPath, Known>,
    /// Names that are not safe to use as local ones.
    rejected: Vec<String>,
}

/// Why no file can be uploaded to `path`: the remote has a folder there, or a
/// file where the path needs a folder.
fn clash(
    folders: &BTreeSet<RelPath>,
    files: &BTreeSet<RelPath>,
    path: &RelPath,
) -> Option<&'static str> {
    if folders.contains(path) {
        Some("the storage service has a folder of this name")
    } else if path.parents().any(|parent| files.contains(&parent)) {
        Some("the storage service has a file in place of its folder")
    } else {
        None
    }
}

type Records = BTreeMap<RelPath, Record>;
/// Receives events as they happen, on the calling thread.
pub type Sink<'a> = &'a dyn Fn(Event);

pub struct Drive {
    root: PathBuf,
    content: PathBuf,
    /// The files below `content`.
    tree: Tree,
    engine: Arc<dyn Engine>,
    /// Held for a whole operation, with the save that ends it: one at a time
    /// per drive. `None` keeps the records in memory only.
    operation: Mutex<Option<Store>>,
    /// Never held during a transfer, so states can be read meanwhile.
    records: Mutex<Records>,
    /// The folders kept on this device. Never held during a transfer, and
    /// `records` is never locked while it is held.
    folder_pins: Mutex<BTreeSet<RelPath>>,
    /// The folders of the last listing, none before the first.
    remote_folders: Mutex<BTreeSet<RelPath>>,
    /// The files of the last listing, none before the first.
    remote_files: Mutex<BTreeSet<RelPath>>,
    /// That of the last listing, empty before the first.
    catalogue: Mutex<Catalogue>,
    rejected_store: Option<PathBuf>,
    /// New local files are not uploaded. Changed only by an operation.
    held: AtomicBool,
    /// The files the last completed sync found held, `None` before the first.
    /// Never held during a transfer.
    found_held: Mutex<Option<BTreeSet<String>>>,
    /// Set at any time, also during an operation.
    paused: AtomicBool,
    /// [`Drive::close`] was called.
    closed: AtomicBool,
    /// The last contact with the engine ended with [`EngineError::Offline`].
    offline: AtomicBool,
    /// The last listing failed for another reason than being offline.
    listing_failed: AtomicBool,
    /// The last sync that got to it failed a file whose own state does not
    /// tell, such as a new one that has no record.
    untold_failure: AtomicBool,
    /// The last field, so that the drive is gone before it tells.
    released: Mutex<Option<Released>>,
}

/// Calls its function when dropped.
struct Released(Box<dyn FnOnce() + Send>);

impl Drop for Released {
    fn drop(&mut self) {
        let released = std::mem::replace(&mut self.0, Box::new(|| {}));
        released();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn parse(path: &str) -> Result<RelPath, DriveError> {
    RelPath::new(path).ok_or(DriveError::InvalidPath)
}

/// `url` as parsed, if it is an absolute `https` address with a host and
/// without a user name or password.
pub(crate) fn safe_web_url(url: &str) -> Option<String> {
    // The parser would drop some of these silently.
    if url.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let url = Url::parse(url).ok()?;
    let safe = url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none();
    safe.then(|| url.into())
}

/// Whether an id of a version is usable.
fn is_safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_VERSION_ID && !id.contains(char::is_control)
}

/// Whether each id is usable and names only one version.
fn are_safe_ids(versions: &[Version]) -> bool {
    let mut seen = BTreeSet::new();
    versions
        .iter()
        .all(|Version { id, .. }| is_safe_id(id) && seen.insert(id))
}

impl Drive {
    /// A drive over `root`, an existing folder, that forgets its records
    /// when dropped. Knows no items until [`refresh`](Self::refresh). Unless
    /// the folder is empty, [its files are held](Self::local_files_held).
    pub fn new(root: &Path, engine: Arc<dyn Engine>) -> io::Result<Self> {
        Self::without_store(root, root, engine)
    }

    fn without_store(root: &Path, content: &Path, engine: Arc<dyn Engine>) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let content = content.canonicalize()?;
        let tree = Tree::open(&content)?;
        Ok(Self {
            held: AtomicBool::new(!tree.is_empty()?),
            tree,
            root,
            content,
            engine,
            operation: Mutex::default(),
            records: Mutex::default(),
            folder_pins: Mutex::default(),
            remote_folders: Mutex::default(),
            remote_files: Mutex::default(),
            catalogue: Mutex::default(),
            found_held: Mutex::default(),
            rejected_store: None,
            paused: AtomicBool::default(),
            closed: AtomicBool::default(),
            offline: AtomicBool::default(),
            listing_failed: AtomicBool::default(),
            untold_failure: AtomicBool::default(),
            released: Mutex::default(),
        })
    }

    /// A drive that keeps its records in `store_file`, whose folder
    /// must exist outside the drive. `identity` names the account and remote;
    /// it is stored, so it must not be a secret. A store that is damaged or
    /// belongs to another identity or root is not used:
    /// [`rejected_store`](Self::rejected_store) tells. Without a store to
    /// trust, the drive writes a new one and starts as [`new`](Self::new)
    /// does.
    pub fn with_store(
        root: &Path,
        engine: Arc<dyn Engine>,
        store_file: &Path,
        identity: &str,
    ) -> io::Result<Self> {
        Self::with_content_folder(root, root, engine, store_file, identity)
    }

    /// As [`with_store`](Self::with_store), with the files in `content`, an
    /// existing folder, instead of in `root`. The store names `root` and must
    /// be outside both. If they differ, as for a mount, the
    /// [catalogue](Self::catalogue) is kept in a file beside the store, and is
    /// there at once.
    pub fn with_content_folder(
        root: &Path,
        content: &Path,
        engine: Arc<dyn Engine>,
        store_file: &Path,
        identity: &str,
    ) -> io::Result<Self> {
        let mut drive = Self::without_store(root, content, engine)?;
        let opened = Store::open(
            store_file,
            &drive.root,
            &drive.content,
            identity,
            drive.local_files_held(),
        )?;
        let FolderPins {
            folders,
            freed,
            copies,
        } = opened.folder_pins;
        let records = opened.entries.into_iter().map(|(path, entry)| {
            let record = Record {
                pinned: entry.pinned,
                // An entry says nothing else, so it is there for this.
                copy: !entry.pinned && entry.base.is_none(),
                base: entry.base,
                ..Record::default()
            };
            (path, record)
        });
        let mut records: Records = records.collect();
        for path in freed {
            records.entry(path).or_default().freed = true;
        }
        for path in copies {
            if let Some(record) = records.get_mut(&path) {
                record.copy = true;
            }
        }
        drive.records = Mutex::new(records);
        drive.folder_pins = Mutex::new(folders);
        drive.operation = Mutex::new(Some(opened.store));
        if drive.content != drive.root {
            let file = catalogue_file(store_file);
            drive.catalogue = Mutex::new(Catalogue::open(&file, identity, &drive.root));
        }
        drive.rejected_store = opened.rejected;
        drive.held = AtomicBool::new(opened.held);
        Ok(drive)
    }

    /// Where the store found on opening was moved, if it could not be
    /// trusted. The drive then started without records.
    pub fn rejected_store(&self) -> Option<&Path> {
        self.rejected_store.as_deref()
    }

    /// Whether local files of unknown origin are left alone: those never
    /// synced with this remote, unless they equal its file of the same path.
    /// So it is for a drive opened without a trusted store over a folder that
    /// was not empty: the files may be another account's.
    pub fn local_files_held(&self) -> bool {
        self.held.load(Ordering::Relaxed)
    }

    /// The local files belong to this account: the next sync uploads them.
    /// If this cannot be saved, they stay held.
    pub fn accept_local_files(&self) -> Result<(), DriveError> {
        self.lift_hold(&mut lock(&self.operation))
    }

    /// The held files, sorted, as the last completed sync found them: `None`
    /// before one, and none once the hold is lifted. Does not wait for a
    /// running operation.
    pub fn held_files(&self) -> Option<Vec<String>> {
        let found = lock(&self.found_held);
        let found = found.as_ref()?.iter();
        let held = self.local_files_held();
        Some(found.filter(|_| held).cloned().collect())
    }

    /// As [`accept_local_files`](Self::accept_local_files), if `paths` are
    /// exactly the [held files](Self::held_files), in any order: so that nobody
    /// accepts a list they were not shown. The hold covers the whole drive, so
    /// a file saved since that sync is accepted too.
    pub fn accept_held_files(&self, paths: &[String]) -> Result<(), DriveError> {
        let mut store = lock(&self.operation);
        let listed: BTreeSet<&String> = paths.iter().collect();
        let held = self.held_files().ok_or(DriveError::HeldChanged)?;
        if !held.iter().eq(listed) {
            return Err(DriveError::HeldChanged);
        }
        self.lift_hold(&mut store)
    }

    fn lift_hold(&self, store: &mut Option<Store>) -> Result<(), DriveError> {
        let before = self.local_files_held();
        let result = self.saving(store, || {
            self.held.store(false, Ordering::Relaxed);
            Ok(())
        });
        if result.is_err() {
            self.held.store(before, Ordering::Relaxed);
        }
        result
    }

    /// Has `released` called once the drive is gone: a mount may keep it
    /// after whoever opened it let go.
    pub(crate) fn when_gone(&self, released: impl FnOnce() + Send + 'static) {
        *lock(&self.released) = Some(Released(Box::new(released)));
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where the drive's files are.
    pub fn content_folder(&self) -> &Path {
        &self.content
    }

    /// What the last listing told of the remote's folders and files, sorted by
    /// path, without web-only items and names that are not safe. Reads no file,
    /// asks the engine nothing and does not wait for a running operation.
    pub fn catalogue(&self) -> Vec<CatalogueEntry> {
        lock(&self.catalogue).entries()
    }

    /// The files of the content folder, for a mount.
    pub(crate) fn tree(&self) -> &Tree {
        &self.tree
    }

    pub(crate) fn listed(&self, path: &RelPath) -> Option<CatalogueEntry> {
        lock(&self.catalogue).get(path)
    }

    pub(crate) fn listed_in(&self, folder: Option<&RelPath>) -> Vec<(String, CatalogueEntry)> {
        lock(&self.catalogue).children(folder)
    }

    /// Notes that a mount removed the file at `path`, or renamed it away. If
    /// the remote may have it, the catalogue no longer shows it (see
    /// [`Catalogue::hide`]). The caller [saves](Self::save_numbers).
    pub(crate) fn removed(&self, path: &RelPath) {
        // Held until the mark is set, so that no upload ends in between.
        let records = lock(&self.records);
        let record = records.get(path);
        // The base first: a newer revision that was seen but not downloaded
        // is a change that must show.
        let revision = record.and_then(|record| {
            let base = record.base.as_ref().map(|base| &base.revision);
            base.or(record.remote.as_ref())
                .map(|r| r.as_str().to_owned())
        });
        let uploading = record.is_some_and(|r| r.activity == Activity::Transferring);
        let mut catalogue = lock(&self.catalogue);
        let listed = catalogue.get(path);
        if uploading || revision.is_some() || listed.is_some() {
            let revision = revision.or_else(|| listed.and_then(|entry| entry.revision));
            catalogue.hide(path, revision);
        }
        catalogue.renumber(path);
    }

    /// Removes the empty folder at `path`, unless it is a
    /// [server folder](Self::is_server_folder), which is `EPERM`.
    pub(crate) fn remove_folder(&self, path: &RelPath) -> io::Result<()> {
        // Held so that no upload ends in between.
        let records = lock(&self.records);
        if self.is_server_folder(&records, path) {
            return Err(Errno::PERM.into());
        }
        self.tree.remove_folder(path)?;
        lock(&self.catalogue).renumber(path);
        Ok(())
    }

    /// Renames the folder at `from` to `to`, whose parents are made as needed.
    /// `EPERM` if either is a [server folder](Self::is_server_folder) or the
    /// remote may have a file at `to`, and `EINVAL` if something below `from`
    /// would get deeper than [`MAX_DEPTH`] allows. A file below `from` that is being
    /// uploaded leaves its old name [hidden](Catalogue::hide), as a renamed
    /// file does. The caller takes the numbers along.
    pub(crate) fn rename_folder(
        &self,
        from: &RelPath,
        to: &RelPath,
        replace: bool,
    ) -> io::Result<()> {
        // Held throughout, so that no upload starts or ends unseen.
        let records = lock(&self.records);
        if self.is_server_folder(&records, from)
            || self.is_server_folder(&records, to)
            || self.has_remote_file_in(&records, to)
        {
            return Err(Errno::PERM.into());
        }
        // The mount would not show it, and a sync would not find it.
        let depth = |path: &RelPath| path.parents().count() + 1;
        if depth(to) > depth(from) && !self.tree.fits_at(from, depth(to))? {
            return Err(Errno::INVAL.into());
        }
        self.tree.make_parents(to)?;
        self.tree.rename(from, to, replace)?;
        let mut catalogue = lock(&self.catalogue);
        for (path, record) in records.iter() {
            if record.activity == Activity::Transferring && is_below(path, from) {
                // The upload moves the mark to what it uploads.
                catalogue.hide(path, None);
            }
        }
        Ok(())
    }

    /// Whether the remote has, or may have, a folder at `path`: the catalogue
    /// has it, or the remote may have a file below it, such as one uploaded
    /// since the last listing.
    fn is_server_folder(&self, records: &Records, path: &RelPath) -> bool {
        records.iter().any(|(below, record)| {
            (record.base.is_some() || record.remote.is_some() || record.web_only)
                && is_below(below, path)
        }) || lock(&self.catalogue).has_folder(path)
    }

    /// Whether the name at `path` is that of a removed file that the remote
    /// still has.
    pub(crate) fn hidden(&self, path: &RelPath) -> bool {
        lock(&self.catalogue).is_marked(path)
    }

    /// Whether the remote may have a file at `path`, shown or not.
    pub(crate) fn has_remote_file(&self, path: &RelPath) -> bool {
        self.has_remote_file_in(&lock(&self.records), path)
    }

    fn has_remote_file_in(&self, records: &Records, path: &RelPath) -> bool {
        let recorded = records
            .get(path)
            .is_some_and(|record| record.base.is_some() || record.remote.is_some());
        let catalogue = lock(&self.catalogue);
        recorded
            || catalogue.is_marked(path)
            || catalogue
                .get(path)
                .is_some_and(|entry| entry.kind == CatalogueKind::File)
    }

    /// See [`Catalogue::renumber`].
    pub(crate) fn renumber(&self, path: &RelPath) {
        lock(&self.catalogue).renumber(path);
    }

    /// Shows the name at `path` again: something is there.
    pub(crate) fn unhide(&self, path: &RelPath) {
        lock(&self.catalogue).unhide(path);
    }

    pub(crate) fn numbers(&self) -> Vec<(RelPath, Numbered)> {
        lock(&self.catalogue).numbers()
    }

    pub(crate) fn number(&self, path: &RelPath, numbered: Numbered) {
        lock(&self.catalogue).number(path, numbered);
    }

    /// To be called before a number is shown to anyone.
    pub(crate) fn save_numbers(&self) {
        lock(&self.catalogue).save();
    }

    /// For a search, which must not keep the drive, and with it its folder,
    /// in use while the server is slow.
    pub(crate) fn engine(&self) -> Arc<dyn Engine> {
        self.engine.clone()
    }

    /// The state of a file, noticing a local change since the last sync.
    /// [`ItemState::Folder`] for a folder of the last listing with nothing
    /// local at its path.
    pub fn state(&self, path: &str) -> Result<ItemState, DriveError> {
        let path = parse(path)?;
        if self.stood_for(&path).is_some() {
            return Ok(ItemState::WebOnly);
        }
        let local = self.tree.digest(&path);
        match (lock(&self.records).get(&path), local) {
            (Some(record), local) => Ok(record.state(local)),
            (None, Ok(Some(_))) => Ok(ItemState::Syncing),
            (None, Ok(None)) if lock(&self.remote_folders).contains(&path) => Ok(ItemState::Folder),
            (None, Ok(None)) => Err(DriveError::NotFound),
            (None, Err(error)) => Err(error.into()),
        }
    }

    /// The state of the whole drive, from the state last reported for each
    /// file. Reads no file, asks the engine nothing and does not wait for a
    /// running operation. So a local change or new file counts only once an
    /// operation has noticed it, and nothing counts before the first one.
    pub fn status(&self) -> Status {
        self.status_with_pending(std::iter::empty(), false)
    }

    /// [`status`](Self::status), also counting watched changes that no
    /// operation has noticed yet. A pending file already reported as syncing
    /// counts once. `unknown` is an overflow, whose number of files is not
    /// known.
    pub(crate) fn status_with_pending<'a>(
        &self,
        pending: impl IntoIterator<Item = &'a RelPath>,
        unknown: bool,
    ) -> Status {
        let mut reported_syncing = BTreeSet::new();
        let (mut files, mut failed) = (0, self.untold_failure.load(Ordering::Relaxed));
        {
            let records = lock(&self.records);
            for (path, record) in records.iter() {
                match record.reported {
                    Some(ItemState::Syncing) => {
                        files += 1;
                        reported_syncing.insert(path.clone());
                    }
                    Some(ItemState::Error) => failed = true,
                    _ => {}
                }
            }
        }
        files += pending
            .into_iter()
            .filter(|path| !reported_syncing.contains(*path) && self.would_upload(path))
            .count();
        if unknown {
            files += 1;
        }
        let state = if self.paused() {
            Overall::Paused
        } else if failed || self.listing_failed.load(Ordering::Relaxed) {
            Overall::Error
        } else if self.offline.load(Ordering::Relaxed) {
            Overall::Offline
        } else if files > 0 {
            Overall::Syncing
        } else {
            Overall::UpToDate
        };
        Status { state, files }
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// While paused, [`sync`](Self::sync) does nothing, and one that is
    /// running stops after its current file. What a person asks for still
    /// works: [`pin`](Self::pin), [`open`](Self::open) and
    /// [`free_up_space`](Self::free_up_space). Returns at once, is forgotten
    /// when the drive is dropped, and starts no sync itself when it ends: the
    /// service does, if it [syncs by itself](crate::service::start_syncing).
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    /// The drive is no longer served: keeping or freeing a folder stops after
    /// its current file, and fails from now on. Returns at once.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }

    fn check_open(&self) -> Result<(), DriveError> {
        match self.closed.load(Ordering::Relaxed) {
            true => Err(io::Error::other("the cloud drive was closed").into()),
            false => Ok(()),
        }
    }

    /// Notes from the result of an engine call whether the service was
    /// reached. Every call goes through here.
    fn contact<T>(&self, result: Result<T, EngineError>) -> Result<T, EngineError> {
        match &result {
            Err(EngineError::Offline) => self.offline.store(true, Ordering::Relaxed),
            // Says nothing about the service.
            Err(EngineError::Local(_)) => {}
            _ => self.offline.store(false, Ordering::Relaxed),
        }
        result
    }

    /// The address of a file's page on the storage service. Transfers and
    /// records nothing, and does not wait for a running operation. For the
    /// stand-in of a web-only item it is the item's.
    pub fn web_url(&self, path: &str) -> Result<String, DriveError> {
        let path = parse(path)?;
        let path = self.stood_for(&path).unwrap_or(path);
        let url = self
            .contact(self.engine.web_url(path.as_str()))?
            .ok_or(DriveError::NoWebUrl)?;
        // The address may be a secret, so the error does not repeat it.
        safe_web_url(&url)
            .ok_or_else(|| EngineError::Other("the web address is not safe to open".into()).into())
    }

    /// The earlier versions of a file, the newest first, without the current
    /// one. Transfers and records nothing, and does not wait for a running
    /// operation.
    pub fn versions(&self, path: &str) -> Result<Vec<Version>, DriveError> {
        let path = parse(path)?;
        let mut versions = self
            .contact(self.engine.versions(path.as_str()))?
            .ok_or(DriveError::NoVersions)?;
        if !are_safe_ids(&versions) {
            // The error does not repeat the untrusted id.
            return Err(EngineError::Other("a version has an unusable id".into()).into());
        }
        versions.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
        Ok(versions)
    }

    /// The shares of a file, as the storage service orders them. Transfers and
    /// records nothing, and does not wait for a running operation. A folder
    /// that the drive knows to hold files is [`DriveError::NotFound`].
    pub fn shares(&self, path: &str) -> Result<Vec<Share>, DriveError> {
        let path = self.shareable(path)?;
        let mut shares = self
            .contact(self.engine.shares(path.as_str()))?
            .ok_or(DriveError::NoSharing)?;
        for share in &mut shares {
            clear_link_name(share);
            let name = share.name.as_deref().unwrap_or_default();
            if name.len() > MAX_SHARE_NAME || name.contains(char::is_control) {
                // The error does not repeat the name.
                return Err(EngineError::Other("a share has an unusable name".into()).into());
            }
        }
        Ok(shares)
    }

    /// As [`shares`](Self::shares), with each share's id, label, creator and
    /// creation time.
    pub fn share_ids(&self, path: &str) -> Result<Vec<ListedShare>, DriveError> {
        let path = self.shareable(path)?;
        let mut shares = self
            .contact(self.engine.listed_shares(path.as_str()))?
            .ok_or(DriveError::NoSharing)?;
        for listed in &mut shares {
            clear_link_name(&mut listed.share);
        }
        if !share::are_usable(&shares) {
            // The error repeats none of them.
            return Err(EngineError::Other("a share has an unusable id or name".into()).into());
        }
        Ok(shares)
    }

    /// The people and groups of the server that the file could be shared
    /// with and that match `query`, exact matches first, at most
    /// [`MAX_RECIPIENTS`]. Changes nothing.
    pub fn recipients(&self, path: &str, query: &str) -> Result<Vec<Recipient>, DriveError> {
        let path = self.shareable(path)?;
        // The search does not name the file, so the server cannot refuse one
        // that does not exist.
        if !lock(&self.records).contains_key(&path) {
            return Err(DriveError::NotFound);
        }
        // The server trims the query before it searches, so what surrounds it
        // neither counts nor is sent. It also trims NUL, a control character,
        // which is refused below. An invisible character must not keep a space
        // next to it from being trimmed.
        let query = query.trim_matches(|c: char| c.is_whitespace() || is_invisible(c));
        // Combining marks only change another character.
        let visible = query
            .chars()
            .filter(|&c| !is_invisible(c) && !is_combining_mark(c))
            .count();
        if visible < 2 || query.contains(breaks_text) {
            return Err(DriveError::BadQuery);
        }
        let mut found = self.sharees(query)?;
        found.truncate(MAX_RECIPIENTS);
        Ok(found)
    }

    /// What the server finds for `query`, all of it checked: only people and
    /// groups, each once.
    fn sharees(&self, query: &str) -> Result<Vec<Recipient>, DriveError> {
        let mut found = self
            .contact(self.engine.find_recipients(query))?
            .ok_or(DriveError::NoSharing)?;
        found.retain(|found| matches!(found.kind, ShareKind::Person | ShareKind::Group));
        let usable = |found: &Recipient| {
            (1..=MAX_SHARE_NAME).contains(&found.id.len())
                && !found.id.chars().any(|c| breaks_text(c) || is_invisible(c))
                && found.name.len() <= MAX_SHARE_NAME
                && !found.name.contains(breaks_text)
        };
        if !found.iter().all(usable) {
            // The error repeats none of them.
            return Err(EngineError::Other("a recipient has an unusable id or name".into()).into());
        }
        let mut seen = BTreeSet::new();
        found.retain(|found| seen.insert((found.kind == ShareKind::Group, found.id.clone())));
        Ok(found)
    }

    /// Makes an earlier version of a file, named by an id from
    /// [`versions`](Self::versions), the current one on the storage service.
    ///
    /// Nothing local is overwritten or uploaded for it: a file with local
    /// content must be synced, and is then brought up to date as by a sync, so
    /// that a save made meanwhile becomes a conflict copy. If that download
    /// fails, the restore has happened and a later sync fetches the content. A
    /// placeholder stays one. Works while paused.
    pub fn restore_version(&self, path: &str, id: &str, sink: Sink) -> Result<(), DriveError> {
        let path = parse(path)?;
        let mut store = lock(&self.operation);
        self.saving(&mut store, || {
            // Such an id names no version. The error does not repeat it.
            if !is_safe_id(id) {
                return Err(DriveError::NotFound);
            }
            if let Err(error) = self.restore_remote(&path, id) {
                self.report(&path, sink);
                return Err(error);
            }
            self.sync_item(&path, false, sink)
        })
    }

    /// Restores on the storage service, if that leaves no local change behind.
    fn restore_remote(&self, path: &RelPath, id: &str) -> Result<(), DriveError> {
        let revision = self.remote_revision(path)?.ok_or(DriveError::NotFound)?;
        if let Some(local) = self.tree.digest(path)? {
            if self.holds(path) {
                return Err(DriveError::Held);
            }
            let records = lock(&self.records);
            let base = records.get(path).and_then(|record| record.base.as_ref());
            if !base.is_some_and(|base| base.digest == local && base.revision == revision) {
                return Err(DriveError::Unsynced);
            }
        }
        self.contact(self.engine.restore(path.as_str(), id, &revision))?
            .ok_or(DriveError::NoVersions)?;
        // No longer the one seen, so local content is not `Synced` even if
        // the download that follows fails.
        if let Some(record) = lock(&self.records).get_mut(path) {
            record.remote = None;
        }
        Ok(())
    }

    /// Reads the remote's listing, without transferring content. Returns
    /// the names it rejected.
    pub fn refresh(&self, sink: Sink) -> Result<Vec<String>, DriveError> {
        let _operation = lock(&self.operation);
        Ok(self.list_remote(sink)?.rejected)
    }

    /// Lists the remote and looks for new local files, then syncs every file:
    /// uploads new ones and local changes, and updates or restores what is
    /// downloaded or pinned. A file that fails does not stop the others.
    ///
    /// A local file that is gone becomes a placeholder and is not deleted
    /// remotely, so a renamed one is a new file and a placeholder at the old
    /// name. While [local files are held](Self::local_files_held), new ones
    /// are only reported, unless the remote has the same content.
    ///
    /// While [paused](Self::set_paused) it only says so in its report.
    pub fn sync(&self, sink: Sink) -> Result<SyncReport, DriveError> {
        let mut store = lock(&self.operation);
        self.saving(&mut store, || {
            if self.paused() {
                return Ok(SyncReport {
                    paused: true,
                    ..SyncReport::default()
                });
            }
            let listing = self.list_remote(sink)?;
            let scan = self.tree.scan();
            let mut report = SyncReport {
                skipped: scan.problems,
                ..SyncReport::default()
            };
            let mut paths: BTreeSet<_> = lock(&self.records).keys().cloned().collect();
            let mut new = scan.files.clone();
            new.retain(|path| !paths.contains(path) && !self.is_stand_in(path));
            if self.local_files_held() {
                report.held = new.iter().map(|path| path.as_str().to_owned()).collect();
            } else {
                paths.extend(new);
            }
            let mut untold = false;
            for path in paths {
                if self.paused() {
                    report.paused = true;
                    break;
                }
                let clash = clash(&listing.folders, &listing.files, &path);
                let result = match clash.filter(|_| self.would_upload(&path)) {
                    Some(text) => Err(io::Error::other(text).into()),
                    None => {
                        let known = listing.known.get(&path);
                        self.sync_item_within(&path, false, sink, &|| true, known)
                    }
                };
                match result {
                    // Deleted on both sides.
                    Ok(()) | Err(DriveError::NotFound) => {}
                    Err(DriveError::Held) => report.held.push(path.as_str().to_owned()),
                    Err(error) => {
                        untold |= !matches!(error, DriveError::Engine(EngineError::Offline))
                            && !self.reported_error(&path);
                        report.failed.push((path.as_str().to_owned(), error));
                    }
                }
            }
            // A sync cut short cannot tell that an earlier failure is over.
            if untold || !report.paused {
                self.untold_failure.store(untold, Ordering::Relaxed);
            }
            report.held.sort();
            if !report.paused && !listing.partial {
                self.drop_gone_folder_pins(&listing);
            }
            if !report.paused {
                self.note_held(&report, &scan.files);
            }
            report.rejected = listing.rejected;
            Ok(report)
        })
    }

    /// Uploads the local changes among the files at `paths`, and syncs nothing
    /// else: it does not list the remote or scan the folder, so it costs a
    /// request or two for each file that changed, however many files the drive
    /// has. Paths that are not files, are not changed or are of a
    /// [held](Self::local_files_held) file are left out; the next
    /// [`sync`](Self::sync) deals with them.
    ///
    /// While [paused](Self::set_paused) it only says so in its report.
    pub fn sync_changed<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a str>,
        sink: Sink,
    ) -> Result<SyncReport, DriveError> {
        let mut store = lock(&self.operation);
        self.saving(&mut store, || {
            let mut report = SyncReport::default();
            let mut untold = false;
            for path in paths.into_iter().filter_map(RelPath::new) {
                if self.paused() {
                    report.paused = true;
                    break;
                }
                if !self.would_upload(&path) || self.holds(&path) {
                    continue;
                }
                // As of the last listing, as the remote may have changed since.
                let clash = clash(
                    &lock(&self.remote_folders),
                    &lock(&self.remote_files),
                    &path,
                );
                let result = match clash {
                    Some(text) => Err(io::Error::other(text).into()),
                    None => self.sync_item(&path, false, sink),
                };
                match result {
                    Ok(()) | Err(DriveError::NotFound | DriveError::Held) => {}
                    Err(error) => {
                        untold |= !matches!(error, DriveError::Engine(EngineError::Offline))
                            && !self.reported_error(&path);
                        report.failed.push((path.as_str().to_owned(), error));
                    }
                }
            }
            // Only a full sync can tell that an earlier failure is over.
            if untold {
                self.untold_failure.store(true, Ordering::Relaxed);
            }
            Ok(report)
        })
    }

    /// Keeps the held files of a completed sync: those it reports as held, and
    /// those of the local `files` that failed before it could tell, such as
    /// when comparing one.
    fn note_held(&self, report: &SyncReport, files: &[RelPath]) {
        let files: BTreeSet<_> = files.iter().map(RelPath::as_str).collect();
        let failed = report.failed.iter().map(|(path, _)| path);
        let failed = failed.filter(|path| {
            files.contains(path.as_str())
                && RelPath::new(path).is_some_and(|path| self.holds(&path))
        });
        let held = report.held.iter().chain(failed).cloned().collect();
        *lock(&self.found_held) = Some(held);
    }

    /// How many local files have content that is not known to be on the
    /// remote: those that differ from their base or have none, such as new
    /// files, conflict copies and held files. Waits for the running operation,
    /// then asks the engine nothing and changes nothing. `None` if that cannot
    /// be told: the folder or a file in it cannot be read, or the store was
    /// [rejected](Self::rejected_store).
    ///
    /// What the [scan](Self::sync) leaves out, such as symlinks and temporary
    /// files, is not counted, and neither are stand-ins.
    pub fn unsynced_files(&self) -> Option<usize> {
        let _operation = lock(&self.operation);
        self.unsynced().map(|paths| paths.len())
    }

    /// Lets `take` have the folder of a drive that was closed, with its
    /// [unsynced files](Self::unsynced_files), sorted, after the running
    /// operation and before any other. If `take` succeeds, the folder is gone
    /// and the drive stores nothing any more.
    pub(crate) fn retire<E>(
        &self,
        take: impl FnOnce(Option<Vec<String>>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut store = lock(&self.operation);
        take(self.unsynced())?;
        *store = None;
        Ok(())
    }

    /// The paths that [`unsynced_files`](Self::unsynced_files) counts. Call it
    /// with the operation lock held.
    fn unsynced(&self) -> Option<Vec<String>> {
        // The folder is also at its root once a mounted drive was closed and
        // moved back, while this drive is the only one that knows it.
        let there = self.tree.is_at(&self.content) || self.tree.is_at(&self.root);
        if self.rejected_store.is_some() || !there {
            return None;
        }
        let scan = self.tree.scan();
        if !scan.problems.is_empty() {
            return None;
        }
        let mut unsynced = Vec::new();
        for path in scan.files {
            // `None`: deleted since the scan.
            if let Some(local) = self.tree.digest(&path).ok()? {
                if self.is_stand_in_content(&path, &local) {
                    continue;
                }
                let records = lock(&self.records);
                let base = records.get(&path).and_then(|record| record.base.as_ref());
                if base.is_none_or(|base| base.digest != local) {
                    unsynced.push(path.as_str().to_owned());
                }
            }
        }
        unsynced.sort();
        Some(unsynced)
    }

    /// Whether a sync would upload one of the files at `paths`: not so for
    /// what a sync wrote itself.
    pub(crate) fn has_changes<'a>(&self, paths: impl IntoIterator<Item = &'a str>) -> bool {
        let mut paths = paths.into_iter().filter_map(RelPath::new);
        paths.any(|path| self.would_upload(&path))
    }

    /// Whether one of the files at `paths` has changes that
    /// [`sync_changed`](Self::sync_changed) leaves out because
    /// [local files are held](Self::local_files_held): only a
    /// [`sync`](Self::sync) of the drive finds what it holds.
    pub fn holds_changed<'a>(&self, paths: impl IntoIterator<Item = &'a str>) -> bool {
        let mut paths = paths.into_iter().filter_map(RelPath::new);
        paths.any(|path| self.would_upload(&path) && self.holds(&path))
    }

    /// Whether a file that is not on the remote has content to upload. One
    /// that cannot be read has not: syncing it gives the error.
    fn would_upload(&self, path: &RelPath) -> bool {
        let Ok(Some(local)) = self.tree.digest(path) else {
            return false;
        };
        if self.is_stand_in_content(path, &local) {
            return false;
        }
        let records = lock(&self.records);
        let base = records.get(path).and_then(|record| record.base.as_ref());
        base.is_none_or(|base| base.digest != local)
    }

    /// Whether `content` at `path` makes it a stand-in. A file synced with
    /// exactly this content is one of the remote's, and not.
    fn is_stand_in_content(&self, path: &RelPath, content: &Digest) -> bool {
        path.has_stand_in_name()
            && *content == stand_in_digest()
            && lock(&self.records)
                .get(path)
                .and_then(|record| record.base.as_ref())
                .is_none_or(|base| base.digest != *content)
    }

    fn is_stand_in(&self, path: &RelPath) -> bool {
        path.has_stand_in_name()
            && matches!(self.tree.digest(path), Ok(Some(local)) if self.is_stand_in_content(path, &local))
    }

    /// The item that the file at `path` stands in for, if it is a stand-in
    /// and the remote has no file of its own name.
    fn stood_for(&self, path: &RelPath) -> Option<RelPath> {
        let remote = lock(&self.records)
            .get(path)
            .is_some_and(|record| record.remote.is_some());
        path.stood_for()
            .filter(|_| !remote && self.is_stand_in(path))
    }

    /// Removes the stand-ins that a listing shows to be out of date, and adds
    /// those that are missing. So that no folder made for one is in the way of
    /// a later file, empty folders go too: those of a removed stand-in that the
    /// remote no longer has, and any where it has a file. Best effort: what
    /// cannot be made or removed fails nothing.
    fn place_stand_ins(&self, listing: &Listing, sink: Sink) {
        let taken = |path: &RelPath| listing.files.contains(path) || listing.folders.contains(path);
        if !listing.partial {
            for path in self.tree.scan().files {
                let Some(item) = path.stood_for() else {
                    continue;
                };
                let wanted = listing.web_only.contains(&item) && !taken(&path);
                if !wanted
                    && self.is_stand_in(&path)
                    && matches!(
                        self.remove(&path, &stand_in_digest(), sink),
                        Ok(Removal::Removed)
                    )
                {
                    let parents: Vec<_> = path.parents().collect();
                    // Innermost first, up to the first one that stays.
                    for folder in parents.iter().rev() {
                        if listing.folders.contains(folder)
                            || !self.tree.remove_empty_folders(folder)
                        {
                            break;
                        }
                    }
                }
            }
            // Also if the stand-in went before the remote folder did.
            for path in &listing.files {
                self.tree.remove_empty_folders(path);
            }
        }
        for path in listing.web_only.iter().filter_map(RelPath::stand_in) {
            if !taken(&path) {
                let _ = self.tree.add_stand_in(&path);
            }
        }
    }

    /// The pinned files, sorted. Reads only the records, so it does not wait
    /// for a running operation.
    pub fn pinned_files(&self) -> Vec<String> {
        let records = lock(&self.records);
        let pinned = records.iter().filter(|(_, record)| record.pinned);
        pinned.map(|(path, _)| path.as_str().to_owned()).collect()
    }

    /// The pinned files and folders, sorted. As
    /// [`pinned_files`](Self::pinned_files), does not wait.
    pub fn pinned(&self) -> Vec<String> {
        let mut pinned = self.pinned_files();
        let folders = lock(&self.folder_pins);
        pinned.extend(folders.iter().map(|folder| folder.as_str().to_owned()));
        pinned.sort();
        pinned.dedup();
        pinned
    }

    /// Always keep on this device: syncs the file now, downloading it if
    /// needed, and keeps it downloaded. On failure the pin stays as it was.
    /// A [held](Self::local_files_held) file is refused.
    ///
    /// A folder below the root, on disk or in the last listing, is pinned with
    /// every file below it, also those that come later. The remote is listed
    /// first: if that fails, nothing changes. Held and web-only files are
    /// left alone. The other pins stay if a file fails, so a later sync
    /// retries it, and the first error is returned; [`DriveError::Held`] if
    /// none failed and a held file was left out.
    pub fn pin(&self, path: &str, sink: Sink) -> Result<(), DriveError> {
        let path = parse(path)?;
        let mut store = lock(&self.operation);
        if self.is_folder(&path) {
            return self.pin_folder(&mut store, &path, sink);
        }
        // Both flags, so that a failure restores both.
        let set = |(pinned, freed)| {
            let mut records = lock(&self.records);
            let record = records.get_mut(&path)?;
            let old = (record.pinned, record.freed);
            (record.pinned, record.freed) = (pinned, freed);
            Some(old)
        };
        let mut before = None;
        let result = self.saving(&mut store, || {
            if self.stood_for(&path).is_some() {
                return Err(DriveError::WebOnly);
            }
            self.sync_item(&path, true, sink)?;
            // No record: the remote deleted it.
            before = Some(set((true, false)).ok_or(DriveError::NotFound)?);
            self.unhide(&path);
            self.save_numbers();
            Ok(())
        });
        if let (Err(_), Some(before)) = (&result, before) {
            set(before);
        }
        result
    }

    /// Whether `path` names a folder: one on disk, or one of the last listing
    /// with nothing local in its place.
    fn is_folder(&self, path: &RelPath) -> bool {
        match self.tree.stat(path) {
            Ok(Some(stat)) => {
                matches!(shown_kind(&stat), Some(NumberKind::Folder))
                    && !lock(&self.remote_files).contains(path)
            }
            Ok(None) => {
                lock(&self.remote_folders).contains(path) || lock(&self.catalogue).has_folder(path)
            }
            Err(_) => false,
        }
    }

    /// The files below `folder` that have a record or are on disk.
    fn files_below(&self, folder: &RelPath) -> BTreeSet<RelPath> {
        let mut files: BTreeSet<_> = self.tree.scan().files.into_iter().collect();
        files.extend(lock(&self.records).keys().cloned());
        files.retain(|path| is_below(path, folder));
        files
    }

    fn pin_folder(
        &self,
        store: &mut Option<Store>,
        folder: &RelPath,
        sink: Sink,
    ) -> Result<(), DriveError> {
        self.check_open()?;
        let listing = self.list_remote(sink)?;
        // The listing may have taken long.
        self.check_open()?;
        let on_disk = matches!(
            self.tree.stat(folder)?.as_ref().and_then(shown_kind),
            Some(NumberKind::Folder)
        );
        if !listing.folders.contains(folder) && (!on_disk || listing.files.contains(folder)) {
            return Err(DriveError::NotFound);
        }
        let mut files = self.files_below(folder);
        let flags = |record: &Record| (record.pinned, record.freed);
        let before: Vec<_> = {
            let records = lock(&self.records);
            let old = |path: &RelPath| (path.clone(), records.get(path).map(flags));
            files.iter().map(old).collect()
        };
        files.retain(|path| {
            let web_only = lock(&self.records)
                .get(path)
                .is_some_and(|record| record.web_only);
            !web_only && !self.is_stand_in(path)
        });
        // A held file gets its pin only once it is known to be the remote's.
        let held: BTreeSet<_> = files
            .iter()
            .filter(|path| self.holds(path) && !matches!(self.tree.digest(path), Ok(None)))
            .cloned()
            .collect();
        let added = lock(&self.folder_pins).insert(folder.clone());
        {
            let mut records = lock(&self.records);
            // Also what is left out now: the person asks for the whole folder.
            for (path, _) in &before {
                if let Some(record) = records.get_mut(path) {
                    record.freed = false;
                }
            }
            for path in files.difference(&held) {
                records.entry(path.clone()).or_default().pinned = true;
            }
        }
        // Saved before the transfers, which may take long.
        if let Err(error) = self.saving(store, || Ok(())) {
            let mut records = lock(&self.records);
            for (path, old) in before {
                match old {
                    Some(old) => {
                        if let Some(record) = records.get_mut(&path) {
                            (record.pinned, record.freed) = old;
                        }
                    }
                    None => {
                        records.remove(&path);
                    }
                }
            }
            if added {
                lock(&self.folder_pins).remove(folder);
            }
            return Err(error);
        }
        self.saving(store, || {
            let (mut failed, mut skipped) = (None, false);
            for path in files {
                self.check_open()?;
                let clash = clash(&listing.folders, &listing.files, &path);
                let result = match clash.filter(|_| self.would_upload(&path)) {
                    Some(text) => Err(io::Error::other(text).into()),
                    None => self.sync_item(&path, true, sink),
                };
                match result {
                    Ok(()) => {
                        if let Some(record) = lock(&self.records).get_mut(&path) {
                            record.pinned = true;
                        }
                        self.unhide(&path);
                    }
                    // Deleted on both sides.
                    Err(DriveError::NotFound) => {}
                    Err(DriveError::Held) => skipped = true,
                    Err(DriveError::WebOnly) => {
                        if let Some(record) = lock(&self.records).get_mut(&path) {
                            record.pinned = false;
                        }
                    }
                    Err(error) => {
                        failed.get_or_insert(error);
                    }
                }
            }
            self.save_numbers();
            match failed {
                Some(error) => Err(error),
                None if skipped => Err(DriveError::Held),
                None => Ok(()),
            }
        })
    }

    /// Drops the pins of folders that the completed `listing` and the disk
    /// both no longer have.
    fn drop_gone_folder_pins(&self, listing: &Listing) {
        lock(&self.folder_pins).retain(|folder| {
            listing.folders.contains(folder)
                || !matches!(
                    self.tree
                        .stat(folder)
                        .map(|stat| stat.as_ref().and_then(shown_kind)),
                    Ok(None | Some(NumberKind::File | NumberKind::Symlink))
                )
        });
    }

    fn under_folder_pin(&self, path: &RelPath) -> bool {
        let folders = lock(&self.folder_pins);
        !folders.is_empty() && path.parents().any(|parent| folders.contains(&parent))
    }

    /// The record of `path`. A new one below a pinned folder is pinned.
    fn record_of<'a>(&self, records: &'a mut Records, path: &RelPath) -> &'a mut Record {
        records.entry(path.clone()).or_insert_with(|| Record {
            // A held file is not kept until the hold no longer covers it.
            pinned: self.under_folder_pin(path)
                && !(self.local_files_held() && !matches!(self.tree.stat(path), Ok(None))),
            ..Record::default()
        })
    }

    /// Pins a file below a pinned folder that was left out as web-only or
    /// held, not one that the person freed.
    fn take_folder_pin(&self, path: &RelPath) {
        if !self.under_folder_pin(path)
            || (self.holds(path) && !matches!(self.tree.digest(path), Ok(None)))
        {
            return;
        }
        if let Some(record) = lock(&self.records).get_mut(path) {
            record.pinned |= !record.freed && !record.web_only;
        }
    }

    /// Unpins a file and drops its local content, once the remote confirms
    /// that it has exactly this content. Refused while a mount has the file
    /// open.
    ///
    /// For a folder, removes the folder pins on, below and above it, and does
    /// this for each file below it. The first refusal is returned, after the
    /// others were freed.
    pub fn free_up_space(&self, path: &str, sink: Sink) -> Result<(), DriveError> {
        let path = parse(path)?;
        let mut store = lock(&self.operation);
        let pinned_here = lock(&self.folder_pins)
            .iter()
            .any(|pin| *pin == path || is_below(pin, &path));
        // Whatever is at the path now, a folder pin there or below goes.
        if pinned_here || self.is_folder(&path) {
            return self.saving(&mut store, || self.free_folder(&path, sink));
        }
        self.saving(&mut store, || self.drop_content(&path, sink))
    }

    fn free_folder(&self, folder: &RelPath, sink: Sink) -> Result<(), DriveError> {
        self.check_open()?;
        // First, so that nothing below is downloaded again.
        lock(&self.folder_pins)
            .retain(|pin| pin != folder && !is_below(pin, folder) && !is_below(folder, pin));
        let mut refused = None;
        let mut files = self.files_below(folder);
        // A file may have taken the folder's place.
        let stat = self.tree.stat(folder);
        if !matches!(
            stat.as_ref().map(|stat| stat.as_ref().and_then(shown_kind)),
            Ok(Some(NumberKind::Folder))
        ) {
            files.insert(folder.clone());
        }
        for path in files {
            self.check_open()?;
            match self.drop_content(&path, sink) {
                Ok(()) | Err(DriveError::NotFound) => {}
                // A stand-in has nothing to free.
                Err(DriveError::WebOnly) if self.stood_for(&path).is_some() => {}
                // No folder leads to it any more, so nothing of it is here.
                Err(DriveError::Local(error)) if error.kind() == io::ErrorKind::NotADirectory => {
                    if let Some(record) = lock(&self.records).get_mut(&path) {
                        record.pinned = false;
                    }
                }
                Err(error) => {
                    refused.get_or_insert(error);
                }
            }
        }
        refused.map_or(Ok(()), Err)
    }

    fn drop_content(&self, path: &RelPath, sink: Sink) -> Result<(), DriveError> {
        if self.stood_for(path).is_some() {
            return Err(DriveError::WebOnly);
        }
        if let Some(local) = self.tree.digest(path)? {
            if self.tree.is_open(path) {
                return Err(DriveError::Open);
            }
            let synced = match lock(&self.records).get(path).and_then(|r| r.base.as_ref()) {
                Some(base) if base.digest == local => base.revision.clone(),
                _ => return Err(DriveError::Unsynced),
            };
            match self.remote_revision(path) {
                Ok(Some(revision)) if revision == synced => {}
                refused => {
                    self.report(path, sink);
                    return Err(refused.err().unwrap_or(DriveError::Unsynced));
                }
            }
            let refused = match self.remove(path, &local, sink)? {
                Removal::Removed => None,
                // Opened since it was looked at.
                Removal::Open => Some(DriveError::Open),
                Removal::Kept | Removal::KeptBoth(_) => Some(DriveError::Unsynced),
            };
            if let Some(refused) = refused {
                self.report(path, sink);
                return Err(refused);
            }
        }
        {
            let mut records = lock(&self.records);
            let record = records.get_mut(path).ok_or(DriveError::NotFound)?;
            record.pinned = false;
            record.freed = true;
            record.base = None;
            record.copy = false;
            record.activity = Activity::Idle;
        }
        self.report(path, sink);
        Ok(())
    }

    /// Opens a file for reading, downloading a placeholder first.
    pub fn open(&self, path: &str, sink: Sink) -> Result<File, DriveError> {
        self.open_within(path, sink, &|| true)
    }

    /// [`Self::open`], asking `admit` before it starts a download. A file that
    /// is local by now asks nothing.
    pub(crate) fn open_within(
        &self,
        path: &str,
        sink: Sink,
        admit: &dyn Fn() -> bool,
    ) -> Result<File, DriveError> {
        let path = parse(path)?;
        let mut store = lock(&self.operation);
        self.saving(&mut store, || self.open_path(&path, sink, admit))
    }

    /// [`Self::open_within`] for a mount: the file is also held open, from
    /// before the operation ends, so that no later one replaces it.
    pub(crate) fn open_held(
        &self,
        path: &RelPath,
        sink: Sink,
        admit: &dyn Fn() -> bool,
    ) -> Result<(File, Held), DriveError> {
        let mut store = lock(&self.operation);
        self.saving(&mut store, || {
            let held = self.tree.hold_open(path);
            Ok((self.open_path(path, sink, admit)?, held))
        })
    }

    fn open_path(
        &self,
        path: &RelPath,
        sink: Sink,
        admit: &dyn Fn() -> bool,
    ) -> Result<File, DriveError> {
        if let Some(file) = self.tree.read(path)? {
            return Ok(file);
        }
        // Once, also if the remote changes and it is looked at again.
        let admitted = Cell::new(false);
        let once = || {
            admitted.set(admitted.get() || admit());
            admitted.get()
        };
        self.sync_item_within(path, true, sink, &once, None)?;
        self.tree.read(path)?.ok_or(DriveError::NotFound)
    }

    /// Runs an operation, then saves once what it changed, also if it
    /// failed. Its own error comes before that of the save.
    fn saving<R>(
        &self,
        store: &mut Option<Store>,
        operation: impl FnOnce() -> Result<R, DriveError>,
    ) -> Result<R, DriveError> {
        let result = operation();
        let saved = match store {
            Some(store) => {
                let (entries, folder_pins) = self.entries();
                store.save(entries, folder_pins, self.local_files_held())
            }
            None => Ok(()),
        };
        let value = result?;
        saved?;
        Ok(value)
    }

    /// What the store keeps: pins, bases, and conflict copies still to be
    /// uploaded, which are the entries with neither, unless pinned. And what
    /// [`FolderPins`] adds.
    fn entries(&self) -> (Entries, FolderPins) {
        let records = lock(&self.records);
        let mut folder_pins = FolderPins {
            folders: lock(&self.folder_pins).clone(),
            ..FolderPins::default()
        };
        for (path, record) in records.iter() {
            if record.base.is_none() && record.pinned && record.copy {
                folder_pins.copies.insert(path.clone());
            }
            let below_pin = || path.parents().any(|p| folder_pins.folders.contains(&p));
            if record.freed && !record.pinned && below_pin() {
                folder_pins.freed.insert(path.clone());
            }
        }
        let entries = records
            .iter()
            .filter(|(_, r)| r.pinned || r.base.is_some() || r.copy)
            .map(|(path, record)| {
                let entry = Entry {
                    pinned: record.pinned,
                    base: record.base.clone(),
                };
                (path.clone(), entry)
            })
            .collect();
        (entries, folder_pins)
    }

    /// Whether a local file at `path` must not be uploaded or moved.
    fn holds(&self, path: &RelPath) -> bool {
        self.local_files_held()
            && lock(&self.records)
                .get(path)
                .is_none_or(|record| record.base.is_none() && !record.copy)
    }

    fn knows(&self, path: &RelPath) -> bool {
        lock(&self.records).contains_key(path)
    }

    fn reported_error(&self, path: &RelPath) -> bool {
        lock(&self.records)
            .get(path)
            .is_some_and(|record| record.reported == Some(ItemState::Error))
    }

    /// Emits the file's state if it is not the one last emitted.
    fn report(&self, path: &RelPath, sink: Sink) {
        let local = self.tree.digest(path);
        let state = {
            let mut records = lock(&self.records);
            let Some(record) = records.get_mut(path) else {
                return;
            };
            let state = record.state(local);
            if record.reported.replace(state) == Some(state) {
                return;
            }
            state
        };
        sink(Event::StateChanged {
            path: path.as_str().to_owned(),
            state,
        });
    }

    fn list_remote(&self, sink: Sink) -> Result<Listing, DriveError> {
        let result = self.list_folders(sink);
        let failed = !matches!(result, Ok(_) | Err(EngineError::Offline));
        self.listing_failed.store(failed, Ordering::Relaxed);
        let mut listing = result?;
        {
            let mut catalogue = lock(&self.catalogue);
            let local = |path: &RelPath| {
                let found = self.tree.stat(path)?;
                Ok(found.and_then(|stat| shown_kind(&stat)))
            };
            catalogue.update(std::mem::take(&mut listing.catalogued), local);
            // Under the lock: the new numbers are saved before they are seen.
            catalogue.save();
        }
        lock(&self.remote_folders).clone_from(&listing.folders);
        lock(&self.remote_files).clone_from(&listing.files);
        self.place_stand_ins(&listing, sink);
        Ok(listing)
    }

    fn list_folders(&self, sink: Sink) -> Result<Listing, EngineError> {
        let mut listing = Listing::default();
        let mut folders = vec![(None::<RelPath>, 0)];
        while let Some((folder, depth)) = folders.pop() {
            let name = folder.as_ref().map_or("", RelPath::as_str);
            let listed = self.contact(self.engine.list(name));
            let items = match listed {
                // Deleted since its parent was listed.
                Err(EngineError::NotFound) if folder.is_some() => {
                    listing.partial = true;
                    continue;
                }
                listed => listed?,
            };
            for item in items {
                let path = match RelPath::child(folder.as_ref(), &item.name) {
                    Some(path) if depth < MAX_DEPTH => path,
                    _ => {
                        listing.rejected.push(item.name);
                        continue;
                    }
                };
                let listed = |kind| Listed {
                    kind,
                    size: item.size,
                    modified: item.modified,
                    revision: None,
                };
                match item.kind {
                    ItemKind::Folder => {
                        let folder = Listed {
                            kind: CatalogueKind::Folder,
                            size: None,
                            modified: None,
                            revision: None,
                        };
                        listing.catalogued.insert(path.clone(), folder);
                        listing.folders.insert(path.clone());
                        folders.push((Some(path), depth + 1));
                    }
                    ItemKind::WebOnly => {
                        listing.catalogued.remove(&path);
                        self.mark_web_only(&path);
                        self.report(&path, sink);
                        listing.web_only.insert(path.clone());
                        listing.known.insert(path.clone(), Known::WebOnly);
                        listing.files.insert(path);
                    }
                    ItemKind::File(revision) => {
                        // A folder of the same name stays one.
                        if !listing.folders.contains(&path) {
                            let file = Listed {
                                revision: Some(revision.as_str().to_owned()),
                                ..listed(CatalogueKind::File)
                            };
                            listing.catalogued.insert(path.clone(), file);
                        }
                        {
                            let mut records = lock(&self.records);
                            let record = self.record_of(&mut records, &path);
                            record.remote = Some(revision.clone());
                            record.web_only = false;
                        }
                        self.report(&path, sink);
                        listing
                            .known
                            .insert(path.clone(), Known::Revision(revision));
                        listing.files.insert(path);
                    }
                }
            }
        }
        Ok(listing)
    }

    fn mark_web_only(&self, path: &RelPath) {
        let mut records = lock(&self.records);
        let record = records.entry(path.clone()).or_default();
        record.web_only = true;
        record.remote = None;
    }

    /// Asks for the current revision, `None` if the remote has no such file,
    /// and notes whether the item is web-only.
    fn remote_revision(&self, path: &RelPath) -> Result<Option<Revision>, DriveError> {
        let revision = match self.contact(self.engine.revision(path.as_str())) {
            Ok(revision) => Some(revision),
            Err(EngineError::NotFound) => None,
            Err(error) => {
                if matches!(error, EngineError::WebOnly) {
                    self.mark_web_only(path);
                }
                return Err(error.into());
            }
        };
        if let Some(record) = lock(&self.records).get_mut(path) {
            if std::mem::take(&mut record.web_only) {
                // The mark had cleared it.
                record.remote = revision.clone();
            }
        }
        Ok(revision)
    }

    /// Brings one file in step and reports its state. `fetch` downloads a
    /// placeholder even if it is not pinned.
    fn sync_item(&self, path: &RelPath, fetch: bool, sink: Sink) -> Result<(), DriveError> {
        self.sync_item_within(path, fetch, sink, &|| true, None)
    }

    /// `admit` is asked before the download of a file that is not there.
    /// `known` is what the last listing gave of the file, if there is one: the
    /// first attempt does not ask for its revision again when nothing changed.
    fn sync_item_within(
        &self,
        path: &RelPath,
        fetch: bool,
        sink: Sink,
        admit: &dyn Fn() -> bool,
        known: Option<&Known>,
    ) -> Result<(), DriveError> {
        self.take_folder_pin(path);
        let mut result = Err(EngineError::RevisionMismatch.into());
        for attempt in 0..ATTEMPTS {
            // Later attempts follow a change, so they ask.
            let known = known.filter(|_| attempt == 0);
            result = self.sync_once(path, fetch, sink, admit, known);
            // The remote changed since it was asked: look again.
            if !matches!(
                result,
                Err(DriveError::Engine(EngineError::RevisionMismatch))
            ) {
                break;
            }
        }
        if matches!(result, Err(DriveError::WebOnly)) {
            // The fetch or the upload may have been the first to tell.
            self.mark_web_only(path);
            if matches!(self.tree.digest(path), Ok(None)) {
                if let Some(record) = lock(&self.records).get_mut(path) {
                    record.copy = false;
                }
                if !fetch {
                    // Nothing was asked for, and there is nothing to transfer.
                    result = Ok(());
                }
            }
        }
        if let Some(record) = lock(&self.records).get_mut(path) {
            record.activity = match &result {
                // None is the file's fault: it stays what it was. A web-only
                // item has its own state.
                Ok(())
                | Err(
                    DriveError::Held
                    | DriveError::WebOnly
                    | DriveError::Limited
                    | DriveError::Engine(EngineError::Offline),
                ) => Activity::Idle,
                Err(_) => Activity::Failed,
            };
        }
        // Comparing a held file may have shown it to be the remote's.
        self.take_folder_pin(path);
        self.report(path, sink);
        result
    }

    fn sync_once(
        &self,
        path: &RelPath,
        fetch: bool,
        sink: Sink,
        admit: &dyn Fn() -> bool,
        known: Option<&Known>,
    ) -> Result<(), DriveError> {
        let mut local = self.tree.digest(path)?;
        if let Some(known) = known.filter(|known| self.is_settled(path, local, fetch, known)) {
            // Nothing is to be done but to note what the listing found, which
            // is all that the request would have found out.
            match (known, local) {
                (Known::Revision(revision), Some(_)) => {
                    self.agree(path, None, Some(revision.clone()));
                }
                (Known::Revision(revision), None) => self.leave_online_only(path, revision),
                (Known::WebOnly, _) => {
                    self.mark_web_only(path);
                    if let Some(record) = lock(&self.records).get_mut(path) {
                        record.copy = false;
                    }
                }
            }
            return Ok(());
        }
        let remote = self.remote_revision(path)?;
        if let Some(content) = local.filter(|local| self.is_stand_in_content(path, local)) {
            // A stand-in is not the user's: nothing to upload or to keep.
            if remote.is_none() {
                lock(&self.records).remove(path);
                return Ok(());
            }
            // The remote has a file of this name, which takes its place.
            if self.remove(path, &content, sink)? != Removal::Removed {
                return Ok(());
            }
            local = None;
        }
        let (pinned, base) = match lock(&self.records).get(path) {
            Some(record) => (
                record.pinned,
                record.base.as_ref().map(|b| (b.revision.clone(), b.digest)),
            ),
            None => (false, None),
        };
        let clean = local.is_some() && local == base.as_ref().map(|(_, digest)| *digest);
        let current = remote.is_some() && remote.as_ref() == base.as_ref().map(|(r, _)| r);
        match (local, remote) {
            (None, None) => {
                lock(&self.records).remove(path);
                Err(DriveError::NotFound)
            }
            (None, Some(revision)) => {
                if fetch || pinned {
                    if !admit() {
                        return Err(DriveError::Limited);
                    }
                    return self.download(path, None, sink);
                }
                self.leave_online_only(path, &revision);
                Ok(())
            }
            (Some(local), remote) if self.holds(path) => self.match_held(path, local, remote),
            (Some(digest), None) if clean => {
                if self.remove(path, &digest, sink)? == Removal::Removed {
                    lock(&self.records).remove(path);
                } else {
                    // Saved meanwhile: the next sync uploads it. Or open,
                    // and left for a later one.
                    self.agree(path, None, None);
                }
                Ok(())
            }
            (Some(_), None) => self.upload(path, None, sink),
            (Some(_), Some(revision)) if current => {
                if clean {
                    self.agree(path, None, Some(revision));
                    Ok(())
                } else {
                    self.upload(path, Some(revision), sink)
                }
            }
            // An open file is not replaced, so nothing is fetched for it. A
            // later sync finds the base as it was.
            (Some(_), Some(revision)) if self.tree.is_open(path) => {
                self.agree(path, None, Some(revision));
                Ok(())
            }
            // The remote changed. `download` keeps a local version that is
            // not the base as a conflict copy.
            (Some(_), Some(_)) => self.download(path, base.map(|(_, digest)| digest), sink),
        }
    }

    /// Whether a sync of the file at `path`, with the `local` content, has
    /// nothing to do but note what the listing gave: the content and revision
    /// are those of the last sync, or there is no content and none is to be
    /// downloaded.
    fn is_settled(
        &self,
        path: &RelPath,
        local: Option<Digest>,
        fetch: bool,
        known: &Known,
    ) -> bool {
        let records = lock(&self.records);
        let record = records.get(path);
        match (known, local) {
            (Known::Revision(listed), Some(local)) => record
                .and_then(|record| record.base.as_ref())
                .is_some_and(|base| base.revision == *listed && base.digest == local),
            (Known::Revision(_), None) => !fetch && !record.is_some_and(|record| record.pinned),
            // Only a file that is not there: a local one gets the error.
            (Known::WebOnly, None) => !fetch,
            (Known::WebOnly, Some(_)) => false,
        }
    }

    /// Records the file at `path` as a placeholder of the remote `revision`.
    fn leave_online_only(&self, path: &RelPath, revision: &Revision) {
        let mut records = lock(&self.records);
        let record = self.record_of(&mut records, path);
        record.remote = Some(revision.clone());
        record.base = None;
        record.copy = false;
    }

    /// Records a held file as synced if the remote has the same content.
    /// Otherwise it is left as it is: a conflict copy would be uploaded. Two
    /// versions found to differ are not downloaded and compared again.
    fn match_held(
        &self,
        path: &RelPath,
        local: Digest,
        remote: Option<Revision>,
    ) -> Result<(), DriveError> {
        let Some(remote) = remote else {
            return Err(DriveError::Held);
        };
        let now = Some((local, remote));
        if lock(&self.records)
            .get(path)
            .is_some_and(|record| record.differs == now)
        {
            return Err(DriveError::Held);
        }
        let mut content = Hashing::new(io::sink());
        let revision = match self.contact(self.engine.fetch(path.as_str(), &mut content)) {
            Ok(revision) => revision,
            // Deleted since its revision was asked for.
            Err(EngineError::NotFound) => return Err(DriveError::Held),
            Err(error) => return Err(error.into()),
        };
        if content.digest() != local {
            if let Some(record) = lock(&self.records).get_mut(path) {
                record.differs = Some((local, revision));
            }
            return Err(DriveError::Held);
        }
        // As for an upload: the base must not outlive the content.
        let file = self.tree.read(path)?.ok_or(DriveError::NotFound)?;
        file.sync_all()?;
        self.tree.sync_folder(path)?;
        self.agree(path, Some(local), Some(revision));
        Ok(())
    }

    /// Records the remote revision, and the base if both sides now have it.
    fn agree(&self, path: &RelPath, digest: Option<Digest>, revision: Option<Revision>) {
        let mut records = lock(&self.records);
        let record = self.record_of(&mut records, path);
        if let (Some(digest), Some(revision)) = (digest, &revision) {
            record.base = Some(Base {
                revision: revision.clone(),
                digest,
            });
            record.copy = false;
        }
        record.remote = revision;
    }

    fn transferring(&self, path: &RelPath, sink: Sink) {
        self.record_of(&mut lock(&self.records), path).activity = Activity::Transferring;
        self.report(path, sink);
    }

    fn download(
        &self,
        path: &RelPath,
        replaces: Option<Digest>,
        sink: Sink,
    ) -> Result<(), DriveError> {
        // A file saved here during the download is no more known than before.
        let known = !self.holds(path);
        self.transferring(path, sink);
        let temporary = self.tree.temporary(path)?;
        let mut content = Hashing::new(&temporary.file);
        let revision = self.contact(self.engine.fetch(path.as_str(), &mut content))?;
        let digest = content.digest();
        let installed =
            self.tree
                .install(temporary, &digest, path, replaces.as_ref(), &|copy| {
                    self.knows(copy)
                })?;
        let copy = match installed {
            Installed::Done => None,
            Installed::KeptBoth(copy) => Some(copy),
            // Opened during the transfer: the base stays for a later sync.
            Installed::Open => {
                self.agree(path, None, Some(revision));
                return Ok(());
            }
        };
        self.unhide(path);
        self.save_numbers();
        // The base must not outlive the content: after a power failure the old
        // content would look like a local edit of the new revision.
        let durable = self.tree.sync_folder(path);
        if durable.is_ok() {
            self.agree(path, Some(digest), Some(revision));
        }
        if let Some(copy) = copy {
            self.conflict(path, &copy, known, sink);
        }
        Ok(durable?)
    }

    /// Drops the local file if its content is `content` and it is not open.
    fn remove(&self, path: &RelPath, content: &Digest, sink: Sink) -> Result<Removal, DriveError> {
        let removal = self.tree.remove(path, content, &|copy| self.knows(copy))?;
        if let Removal::KeptBoth(copy) = &removal {
            self.conflict(path, copy, true, sink);
        }
        Ok(removal)
    }

    /// Records a conflict copy, a new local file, and tells about it. The
    /// next sync uploads it, unless files are held and it is not `known` to be
    /// this account's.
    fn conflict(&self, path: &RelPath, copy: &RelPath, known: bool, sink: Sink) {
        {
            let mut records = lock(&self.records);
            // One that is not known to be this account's is held, not pinned.
            let record = match known {
                true => self.record_of(&mut records, copy),
                false => records.entry(copy.clone()).or_default(),
            };
            record.copy = known;
        }
        sink(Event::Conflict {
            path: path.as_str().to_owned(),
            copy: copy.as_str().to_owned(),
        });
        self.report(copy, sink);
    }

    fn upload(
        &self,
        path: &RelPath,
        replaces: Option<Revision>,
        sink: Sink,
    ) -> Result<(), DriveError> {
        self.transferring(path, sink);
        let file = self.tree.read(path)?.ok_or(DriveError::NotFound)?;
        // The digest is of the bytes sent: a save during the upload differs
        // from it and so is still an unsynced change. The size is settled now,
        // so a file that grows is sent as it was and one that shrinks fails.
        let size = file.metadata()?.len();
        let mut content = Hashing::new(Exactly::new(&file, size));
        let uploaded = self
            .engine
            .upload(path.as_str(), &mut content, size, replaces.as_ref());
        let revision = self.contact(uploaded)?;
        let digest = content.digest();
        // As for a download: the app that saved the file may not have synced.
        // A folder renamed meanwhile is no failure of the upload: the content
        // is on disk, and no longer at this path.
        let durable = file
            .sync_all()
            .and_then(|()| match self.tree.sync_folder(path) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    Ok(())
                }
                synced => synced,
            });
        if durable.is_ok() {
            self.agree(path, Some(digest), Some(revision.clone()));
        }
        // After `agree`: a mark that `removed` set from the replaced base is
        // moved here, and a later one has the new base.
        let mut catalogue = lock(&self.catalogue);
        catalogue.uploaded(path, revision.as_str());
        catalogue.save();
        Ok(durable?)
    }
}

/// Saves that race with a removal. The other tests of the drive are in
/// `tests/sync.rs`; these need the hook in [`crate::tree`].
#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;

    use super::*;
    use crate::support::MockRemote;
    use crate::tree::tests::while_next_aside;

    const COPY: &str = "a (conflicted copy).txt";

    /// A drive with `a.txt` pinned at "one".
    fn pinned() -> (tempfile::TempDir, Arc<MockRemote>, Drive) {
        let dir = tempfile::tempdir().unwrap();
        let remote = MockRemote::with(&[("a.txt", "one")]);
        let drive = Drive::new(dir.path(), remote.clone()).unwrap();
        drive.pin("a.txt", &|_| {}).unwrap();
        (dir, remote, drive)
    }

    /// Saves twice during the next removal: before the file moves aside and
    /// after.
    fn save_twice(dir: &tempfile::TempDir, remote: &MockRemote) {
        let file = dir.path().join("a.txt");
        let again = file.clone();
        remote.during_next_revision(move || fs::write(file, "first save").unwrap());
        while_next_aside(move || fs::write(again, "second save").unwrap());
    }

    fn assert_both_kept(
        dir: &tempfile::TempDir,
        remote: &MockRemote,
        drive: &Drive,
        events: &[Event],
    ) {
        let read = |name| fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(read("a.txt"), "second save");
        assert_eq!(read(COPY), "first save");
        assert!(
            events.contains(&Event::Conflict {
                path: "a.txt".into(),
                copy: COPY.into()
            }),
            "{events:?}"
        );
        for path in ["a.txt", COPY] {
            assert!(
                events.contains(&Event::StateChanged {
                    path: path.into(),
                    state: ItemState::Syncing
                }),
                "{path}: {events:?}"
            );
        }
        let report = drive.sync(&|_| {}).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(remote.read("a.txt").unwrap(), "second save");
        assert_eq!(remote.read(COPY).unwrap(), "first save");
        for path in ["a.txt", COPY] {
            assert_eq!(drive.state(path).unwrap(), ItemState::Synced);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn saves_during_a_remote_deletion_are_both_kept_signalled_and_uploaded() {
        let (dir, remote, drive) = pinned();
        remote.remove("a.txt");
        save_twice(&dir, &remote);
        let events = RefCell::default();
        let sink = |event| RefCell::<Vec<_>>::borrow_mut(&events).push(event);
        assert!(drive.sync(&sink).unwrap().failed.is_empty());
        assert_both_kept(&dir, &remote, &drive, &events.borrow());
    }

    #[test]
    fn saves_during_free_up_space_are_both_kept_signalled_and_uploaded() {
        let (dir, remote, drive) = pinned();
        save_twice(&dir, &remote);
        let events = RefCell::default();
        let sink = |event| RefCell::<Vec<_>>::borrow_mut(&events).push(event);
        assert!(matches!(
            drive.free_up_space("a.txt", &sink),
            Err(DriveError::Unsynced)
        ));
        assert_both_kept(&dir, &remote, &drive, &events.borrow());
    }

    /// The version moved aside is the synced one, so it goes, but the file
    /// saved in its place must still be uploaded.
    #[test]
    fn a_save_while_the_synced_version_is_removed_is_uploaded() {
        for deleted_remotely in [true, false] {
            let (dir, remote, drive) = pinned();
            let file = dir.path().join("a.txt");
            while_next_aside(move || fs::write(file, "saved meanwhile").unwrap());
            if deleted_remotely {
                remote.remove("a.txt");
                assert!(drive.sync(&|_| {}).unwrap().failed.is_empty());
            } else {
                assert!(matches!(
                    drive.free_up_space("a.txt", &|_| {}),
                    Err(DriveError::Unsynced)
                ));
            }
            assert_eq!(drive.state("a.txt").unwrap(), ItemState::Syncing);
            drive.sync(&|_| {}).unwrap();
            assert_eq!(remote.read("a.txt").unwrap(), "saved meanwhile");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }
}
