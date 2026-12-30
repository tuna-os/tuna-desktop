//! A FUSE file system at a drive's public root (ADR 0020, sub-slices 3a-2a,
//! 3d-2a, 3d-2b-1, 3d-2b-2a and 3d-2b-2b). The service mounts new drive folders with it under
//! `--placeholders` (3a-2b).
//!
//! A folder shows the entries of the content folder and, where that has none
//! of the name, those of the catalogue. Looking and listing never ask the
//! engine anything. Opening a file that is online-only downloads it first,
//! within what the [`Guard`] allows. The root has an empty `.nomedia` file
//! that is nowhere else, unless the drive has a file of that name.
//!
//! Files can be written and new files and folders made, all in the content
//! folder, from where a sync uploads them. Opening or truncating an online-only
//! file downloads it first. Local files, and folders that only this device
//! has, can be removed and renamed, in the content folder only: nothing is
//! removed or renamed on the server, and the old name of a file is hidden until
//! it changes there. Online-only files and server folders cannot be removed or
//! renamed, and no rename takes anything past the depth limit. Symlinks can be
//! made, and are not synced, and local files can be hard-linked, each name
//! with a number of its own. Free space is that of the content folder.
//!
//! Nothing here logs: names and errors may be private.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use fuser::{
    BackgroundSession, Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags,
    Generation, INodeNo, LockOwner, Mode, MountOption, OpenAccMode, OpenFlags, Owner, RenameFlags,
    ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen,
    ReplyStatfs, ReplyWrite, Request, SecurityContext, SetAttr, TimeOrNow, WriteFlags,
};
use rustix::fs::{OFlags, Stat, StatVfs, Timespec, Timestamps, UTIME_NOW, UTIME_OMIT};

use crate::catalogue::{is_below, new_inode, CatalogueEntry, CatalogueKind, NumberKind, Numbered};
use crate::drive::{Drive, DriveError};
use crate::engine::EngineError;
use crate::guard::{Caller, Guard};
use crate::tree::{is_temporary, Held, RelPath, MAX_DEPTH};

/// The kernel asks again each time: a download may change a file's size.
const TTL: Duration = Duration::ZERO;
const NAME: &str = "tuna-clouddrive";
const ROOT: u64 = INodeNo::ROOT.0;
/// Asks indexers to skip the drive. Only the mount has it.
const NOMEDIA: &str = ".nomedia";
/// Above every number of the catalogue, so the same after a restart.
const NOMEDIA_INODE: u64 = u64::MAX - 1;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Detaches the mount at `root` if a killed service left it there: it is of
/// this file system, and nothing answers it. Any other mount stays, as does one
/// that cannot be detached.
pub(crate) fn detach_dead(root: &Path) {
    let Ok(table) = std::fs::read("/proc/self/mountinfo") else {
        return;
    };
    if is_dead_own_mount(&table, root, |root| std::fs::read_dir(root).map(drop)) {
        // What fails shows when the folder is used. Its errors name it.
        let _ = Command::new("fusermount3")
            .args(["-u", "-z", "--"])
            .arg(root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Whether the mount at `root` in the `mountinfo` table is of this file system
/// and dead. `access` is only tried on one of this file system.
fn is_dead_own_mount(
    table: &[u8],
    root: &Path,
    access: impl FnOnce(&Path) -> io::Result<()>,
) -> bool {
    let own = format!("fuse.{NAME}");
    mounted_type(table, root) == Some(own.as_bytes())
        && access(root).is_err_and(|error| {
            error.raw_os_error() == Some(rustix::io::Errno::NOTCONN.raw_os_error())
        })
}

/// The file system type of the mount at `point` in a `mountinfo` table, of the
/// last one if several are stacked there: that one is on top.
fn mounted_type<'a>(table: &'a [u8], point: &Path) -> Option<&'a [u8]> {
    let lines = table.split(|&byte| byte == b'\n');
    let mut types = lines.filter_map(|line| {
        let mut fields = line.split(|&byte| byte == b' ');
        if unescape(fields.nth(4)?) != point.as_os_str().as_bytes() {
            return None;
        }
        // Optional fields, as many as there are, end with a dash.
        fields.find(|field| *field == b"-")?;
        fields.next()
    });
    types.next_back()
}

/// A path in `mountinfo` has space, tab, newline and backslash as `\ooo`.
fn unescape(field: &[u8]) -> Vec<u8> {
    let mut path = Vec::with_capacity(field.len());
    let mut rest = field;
    while let Some((&byte, after)) = rest.split_first() {
        let octal = after.get(..3).filter(|_| byte == b'\\').and_then(|digits| {
            let digits = std::str::from_utf8(digits).ok()?;
            u8::from_str_radix(digits, 8).ok()
        });
        match octal {
            Some(escaped) => {
                path.push(escaped);
                rest = &after[3..];
            }
            None => {
                path.push(byte);
                rest = after;
            }
        }
    }
    path
}

/// A mounted drive. Dropping it unmounts, lazily if a file is still open: a
/// download under way is left to finish.
pub struct Mounted {
    stopped: Arc<AtomicBool>,
    /// `false` once the session has ended, which for a lazy unmount is after
    /// the last open file or working directory in it is closed.
    alive: Arc<AtomicBool>,
    _session: BackgroundSession,
}

impl Mounted {
    /// Whether the session is still running, also after this is dropped.
    pub(crate) fn alive(&self) -> Arc<AtomicBool> {
        self.alive.clone()
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        // The opens still waiting for a download are not to start one.
        self.stopped.store(true, Ordering::Relaxed);
    }
}

/// Mounts `drive` at its [root](Drive::root), which must be empty
/// and apart from its [content folder](Drive::content_folder), so
/// [`Drive::with_content_folder`] made it. Needs `/dev/fuse` and
/// `fusermount3`. All mounts share one [`Guard`].
pub fn mount(drive: Arc<Drive>) -> io::Result<Mounted> {
    mount_guarded(drive, Guard::shared())
}

/// [`mount`], with a guard of the caller's.
pub fn mount_guarded(drive: Arc<Drive>, guard: Arc<Guard>) -> io::Result<Mounted> {
    let root = drive.root().to_owned();
    let content = drive.content_folder();
    let refused = |why| Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    // The service must never open anything below its own mount.
    if content.starts_with(&root) || root.starts_with(content) {
        return refused("the content folder is not apart from the mount point");
    }
    // A mount would hide what is there.
    if std::fs::read_dir(&root)?.next().is_some() {
        return refused("the mount point is not empty");
    }

    let stopped = Arc::new(AtomicBool::new(false));
    let (downloads, queue) = mpsc::channel::<(RelPath, Caller, Waiting)>();
    let view = Arc::new(View::new(drive.clone()));
    let handles = Arc::new(Handles::default());
    let alive = Arc::new(AtomicBool::new(true));
    let ending = Arc::new(Ending(alive.clone()));
    let filesystem = DriveFs {
        view: view.clone(),
        handles: handles.clone(),
        downloads,
        guard: guard.clone(),
        _ending: ending.clone(),
    };
    let mut config = Config::default();
    config.mount_options = vec![
        MountOption::NoDev,
        MountOption::NoSuid,
        MountOption::DefaultPermissions,
        MountOption::FSName(NAME.into()),
        MountOption::Subtype(NAME.into()),
    ];
    let session = fuser::spawn_mount(filesystem, &root, &config)?;
    // A thread of its own: a download waits for the drive's running
    // operation, and looking must not wait with it. It ends with the session.
    let stop = stopped.clone();
    std::thread::Builder::new()
        .name("clouddrive-open".into())
        .spawn(move || {
            // Also ends the mount, for as long as a download is under way.
            let _ending = ending;
            for (path, caller, waiting) in queue {
                if stop.load(Ordering::Relaxed) {
                    waiting.error(Errno::ENOTCONN);
                    continue;
                }
                let listed = drive.listed(&path).and_then(|entry| entry.size);
                let admit = || guard.admit(listed.unwrap_or(0), &caller);
                // Held until the reply, so that the file stays the one
                // downloaded here.
                let (file, held) = match drive.open_held(&path, &|_| {}, &admit) {
                    Ok(opened) => opened,
                    Err(error) => {
                        waiting.error(errno(&error));
                        continue;
                    }
                };
                match waiting {
                    Waiting::Open(inode, access, reply) => {
                        let file = match access {
                            OFlags::RDONLY => Ok(file),
                            access => drive.tree().open_file(&path, access),
                        };
                        match file {
                            Ok(file) => {
                                let handle = handles.file(inode, file, Some(held));
                                reply.opened(handle, FopenFlags::empty())
                            }
                            Err(error) => reply.error(io_errno(&error)),
                        }
                    }
                    Waiting::Change(inode, changes, reply) => {
                        match view.change(inode, &changes, None) {
                            Ok(Changed::Done(attributes)) => reply.attr(&TTL, &attributes),
                            // Gone again since the download.
                            Ok(Changed::Download(_)) => reply.error(Errno::EIO),
                            Err(error) => reply.error(error),
                        }
                    }
                }
            }
        })?;
    Ok(Mounted {
        stopped,
        alive,
        _session: session,
    })
}

fn errno(error: &DriveError) -> Errno {
    match error {
        DriveError::Engine(EngineError::Offline) => Errno::ENETUNREACH,
        DriveError::NotFound | DriveError::InvalidPath => Errno::ENOENT,
        DriveError::Limited => Errno::EAGAIN,
        DriveError::Local(error) => io_errno(error),
        _ => Errno::EIO,
    }
}

fn io_errno(error: &io::Error) -> Errno {
    error.raw_os_error().map_or(Errno::EIO, Errno::from_i32)
}

/// A request that waits for a download.
enum Waiting {
    Open(u64, OFlags, ReplyOpen),
    /// A change of size, with what else was asked with it.
    Change(u64, Box<SetAttr>, ReplyAttr),
}

impl Waiting {
    fn error(self, error: Errno) {
        match self {
            Self::Open(_, _, reply) => reply.error(error),
            Self::Change(_, _, reply) => reply.error(error),
        }
    }
}

/// What [`View::change`] did.
enum Changed {
    Done(FileAttr),
    /// The file at the path is to be downloaded first.
    Download(RelPath),
}

fn access(flags: OpenFlags) -> OFlags {
    match flags.acc_mode() {
        OpenAccMode::O_RDONLY => OFlags::RDONLY,
        OpenAccMode::O_WRONLY => OFlags::WRONLY,
        OpenAccMode::O_RDWR => OFlags::RDWR,
    }
}

/// Whether an open is one that should leave no trace, as GLib's when a file's
/// name leaves its type open (`*.png`, which may also be animated) and Files
/// lists it. It may not start a download. Not to be answered with `EPERM`:
/// GLib then opens the file again without the flag.
fn looks_on(flags: OpenFlags) -> bool {
    OFlags::from_bits_retain(flags.0 as _).contains(OFlags::NOATIME)
}

fn timespec(time: Option<TimeOrNow>) -> Timespec {
    let (seconds, nanoseconds) = match time {
        None => (0, UTIME_OMIT),
        Some(TimeOrNow::Now) => (0, UTIME_NOW),
        Some(TimeOrNow::SpecificTime(at)) => match at.duration_since(SystemTime::UNIX_EPOCH) {
            Ok(after) => (after.as_secs() as i64, after.subsec_nanos().into()),
            Err(error) => {
                let before = error.duration();
                let (seconds, nanoseconds) = (before.as_secs() as i64, before.subsec_nanos());
                match nanoseconds {
                    0 => (-seconds, 0),
                    part => (-seconds - 1, (1_000_000_000 - part).into()),
                }
            }
        },
    };
    Timespec {
        tv_sec: seconds,
        tv_nsec: nanoseconds as _,
    }
}

/// Whether nothing may be made under this name at the root: files trashed
/// there would be uploaded.
fn is_trash(name: &str) -> bool {
    name.strip_prefix(".Trash").is_some_and(|rest| {
        let user = rest.strip_prefix('-');
        rest.is_empty()
            || user.is_some_and(|user| {
                !user.is_empty() && user.bytes().all(|byte| byte.is_ascii_digit())
            })
    })
}

fn number_kind(kind: FileType) -> NumberKind {
    match kind {
        FileType::Directory => NumberKind::Folder,
        FileType::Symlink => NumberKind::Symlink,
        // Nothing else is shown.
        _ => NumberKind::File,
    }
}

fn file_type(stat: &Stat) -> Option<FileType> {
    match rustix::fs::FileType::from_raw_mode(stat.st_mode) {
        rustix::fs::FileType::RegularFile => Some(FileType::RegularFile),
        rustix::fs::FileType::Directory => Some(FileType::Directory),
        rustix::fs::FileType::Symlink => Some(FileType::Symlink),
        _ => None,
    }
}

/// What a mount shows for a local item, `None` if nothing.
pub(crate) fn shown_kind(stat: &Stat) -> Option<NumberKind> {
    file_type(stat).map(number_kind)
}

#[derive(Default)]
struct Numbers {
    by_path: HashMap<RelPath, Numbered>,
    /// The root is not here.
    by_inode: HashMap<u64, RelPath>,
}

/// An item as the mount shows it.
enum Item {
    /// In the content folder.
    Local(Stat),
    /// In the catalogue only.
    Listed(CatalogueEntry),
    /// The [`NOMEDIA`] file.
    NoMedia,
}

impl Item {
    /// `None` for what is not shown: pipes, sockets and devices.
    fn kind(&self) -> Option<FileType> {
        match self {
            Self::Local(stat) => file_type(stat),
            Self::NoMedia => Some(FileType::RegularFile),
            Self::Listed(entry) => Some(match entry.kind {
                CatalogueKind::Folder => FileType::Directory,
                CatalogueKind::File => FileType::RegularFile,
            }),
        }
    }
}

/// What the mount shows, apart from how FUSE asks for it.
struct View {
    drive: Arc<Drive>,
    numbers: Mutex<Numbers>,
}

fn time(seconds: i64, nanoseconds: u32) -> SystemTime {
    let whole = Duration::from_secs(seconds.unsigned_abs());
    let epoch = SystemTime::UNIX_EPOCH;
    let at = if seconds < 0 {
        epoch.checked_sub(whole)
    } else {
        epoch.checked_add(whole)
    };
    at.and_then(|at| at.checked_add(Duration::from_nanos(nanoseconds.into())))
        .unwrap_or(epoch)
}

fn attr(inode: u64, kind: FileType, size: u64, modified: SystemTime, perm: u16) -> FileAttr {
    FileAttr {
        ino: INodeNo(inode),
        size,
        blocks: size.div_ceil(512),
        atime: modified,
        mtime: modified,
        ctime: modified,
        crtime: modified,
        kind,
        perm,
        nlink: if kind == FileType::Directory { 2 } else { 1 },
        uid: rustix::process::getuid().as_raw(),
        gid: rustix::process::getgid().as_raw(),
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}

/// Of an item in the content folder. Owner and times are the content file's,
/// so that a change of them shows.
fn local_attr(inode: u64, kind: FileType, stat: &Stat) -> FileAttr {
    let size = match kind {
        FileType::Directory => 0,
        _ => u64::try_from(stat.st_size).unwrap_or(0),
    };
    let modified = time(stat.st_mtime, stat.st_mtime_nsec as u32);
    let perm = (stat.st_mode & 0o777) as u16;
    // Of a file with more than one name, also as each has its own number.
    let nlink = match kind {
        FileType::Directory => 2,
        _ => stat.st_nlink as u32,
    };
    FileAttr {
        nlink,
        atime: time(stat.st_atime, stat.st_atime_nsec as u32),
        ctime: time(stat.st_ctime, stat.st_ctime_nsec as u32),
        uid: stat.st_uid,
        gid: stat.st_gid,
        ..attr(inode, kind, size, modified, perm)
    }
}

impl View {
    fn new(drive: Arc<Drive>) -> Self {
        let mut numbers = Numbers::default();
        for (path, numbered) in drive.numbers() {
            numbers.by_inode.insert(numbered.inode, path.clone());
            numbers.by_path.insert(path, numbered);
        }
        Self {
            drive,
            numbers: Mutex::new(numbers),
        }
    }

    /// The path of an inode that was given out, `None` for the root.
    fn path(&self, inode: u64) -> Result<Option<RelPath>, Errno> {
        if inode == ROOT {
            return Ok(None);
        }
        if inode == NOMEDIA_INODE {
            return RelPath::new(NOMEDIA).map(Some).ok_or(Errno::ENOENT);
        }
        let numbers = lock(&self.numbers);
        let path = numbers.by_inode.get(&inode).ok_or(Errno::ENOENT)?;
        Ok(Some(path.clone()))
    }

    fn child(&self, folder: u64, name: &OsStr) -> Result<RelPath, Errno> {
        let folder = self.path(folder)?;
        let name = name.to_str().ok_or(Errno::ENOENT)?;
        let path = RelPath::child(folder.as_ref(), name).ok_or(Errno::ENOENT)?;
        if is_temporary(name.as_bytes()) || path.as_str().split('/').count() > MAX_DEPTH {
            return Err(Errno::ENOENT);
        }
        Ok(path)
    }

    /// The content folder first, then the catalogue.
    fn item(&self, path: &RelPath) -> Result<Item, Errno> {
        match self.drive.tree().stat(path) {
            Ok(Some(stat)) => Ok(Item::Local(stat)),
            Ok(None) => match self.drive.listed(path) {
                Some(entry) => Ok(Item::Listed(entry)),
                None if path.as_str() == NOMEDIA => Ok(Item::NoMedia),
                None => Err(Errno::ENOENT),
            },
            Err(error) => Err(io_errno(&error)),
        }
    }

    /// The same number for as long as the path has the same kind of item,
    /// also after a restart. One that the catalogue lost and then got again
    /// is new. The caller [saves](Drive::save_numbers) before it replies.
    fn number(&self, path: &RelPath, kind: FileType) -> u64 {
        let kind = number_kind(kind);
        let listed = self
            .drive
            .listed(path)
            .filter(|entry| NumberKind::from(entry.kind) == kind)
            .map(|entry| entry.inode);
        let mut numbers = lock(&self.numbers);
        let known = numbers.by_path.get(path).copied().filter(|known| {
            let renewed = known.listed && listed.is_some_and(|inode| inode != known.inode);
            known.kind == kind && !renewed
        });
        let numbered = known.unwrap_or_else(|| {
            // Not one that this path had as another kind.
            let listed = listed.filter(|inode| !numbers.by_inode.contains_key(inode));
            let numbered = Numbered {
                inode: listed.unwrap_or_else(new_inode),
                kind,
                listed: listed.is_some(),
            };
            numbers.by_inode.insert(numbered.inode, path.clone());
            numbers.by_path.insert(path.clone(), numbered);
            numbered
        });
        self.drive.number(path, numbered);
        numbered.inode
    }

    fn attributes(&self, path: &RelPath) -> Result<FileAttr, Errno> {
        let item = self.item(path)?;
        let kind = item.kind().ok_or(Errno::ENOENT)?;
        let (size, modified, perm) = match item {
            Item::Local(stat) => {
                let inode = self.number(path, kind);
                self.drive.save_numbers();
                return Ok(local_attr(inode, kind, &stat));
            }
            Item::Listed(entry) => {
                let (size, perm) = match entry.kind {
                    CatalogueKind::Folder => (0, 0o700),
                    // Never 0 for unknown: nothing would be read.
                    CatalogueKind::File => (entry.size.ok_or(Errno::EIO)?, 0o600),
                };
                (size, time(entry.modified.unwrap_or(0), 0), perm)
            }
            Item::NoMedia => {
                let modified = SystemTime::UNIX_EPOCH;
                return Ok(attr(NOMEDIA_INODE, kind, 0, modified, 0o400));
            }
        };
        let inode = self.number(path, kind);
        self.drive.save_numbers();
        Ok(attr(inode, kind, size, modified, perm))
    }

    fn inode_attributes(&self, inode: u64) -> Result<FileAttr, Errno> {
        match self.path(inode)? {
            Some(path) => {
                let attributes = self.attributes(&path)?;
                // Another kind of item has taken the path.
                if attributes.ino.0 != inode {
                    return Err(Errno::ENOENT);
                }
                Ok(attributes)
            }
            None => {
                // By the descriptor: the folder may have moved, and an old
                // mount goes on serving it.
                let content = self.drive.tree().root_stat();
                let content = content.map_err(|error| io_errno(&error))?;
                Ok(local_attr(ROOT, FileType::Directory, &content))
            }
        }
    }

    /// The attributes of an open file that has no path any more, as it was
    /// removed or replaced.
    fn unnamed(&self, inode: u64, file: &File) -> Result<FileAttr, Errno> {
        let stat = rustix::fs::fstat(file).map_err(|error| io_errno(&error.into()))?;
        Ok(local_attr(inode, FileType::RegularFile, &stat))
    }

    /// The space of the file system that writes go to.
    fn space(&self) -> Result<StatVfs, Errno> {
        let space = self.drive.tree().root_space();
        space.map_err(|error| io_errno(&error))
    }

    /// The entries of a folder, sorted by name, with `.` and `..`.
    fn entries(&self, inode: u64) -> Result<Vec<(u64, FileType, String)>, Errno> {
        let folder = self.path(inode)?;
        let mut items: std::collections::BTreeMap<String, Item> = self
            .drive
            .listed_in(folder.as_ref())
            .into_iter()
            .map(|(name, entry)| (name, Item::Listed(entry)))
            .collect();
        let local = self.drive.tree().list(folder.as_ref());
        for (name, stat) in local.map_err(|error| io_errno(&error))? {
            items.insert(name, Item::Local(stat));
        }
        if folder.is_none() {
            items.entry(NOMEDIA.to_owned()).or_insert(Item::NoMedia);
        }
        let parent = match folder.as_ref().and_then(|folder| folder.parents().last()) {
            Some(parent) => self.number(&parent, FileType::Directory),
            None => ROOT,
        };
        let mut entries = vec![
            (inode, FileType::Directory, ".".to_owned()),
            (parent, FileType::Directory, "..".to_owned()),
        ];
        for (name, item) in items {
            let child = self.child(inode, OsStr::new(&name));
            if let (Ok(path), Some(kind)) = (child, item.kind()) {
                let number = match item {
                    Item::NoMedia => NOMEDIA_INODE,
                    _ => self.number(&path, kind),
                };
                entries.push((number, kind, name));
            }
        }
        // Once for the whole folder.
        self.drive.save_numbers();
        Ok(entries)
    }

    /// The path that `name` in `folder` would have, if a file or folder may
    /// be put there. `components` is the most it may have.
    fn target(&self, folder: u64, name: &OsStr, components: usize) -> Result<RelPath, Errno> {
        let folder = self.path(folder)?;
        let name = name.to_str().ok_or(Errno::EINVAL)?;
        if folder.is_none() && is_trash(name) {
            return Err(Errno::EPERM);
        }
        let path = RelPath::child(folder.as_ref(), name).ok_or(Errno::EINVAL)?;
        if is_temporary(name.as_bytes()) || path.as_str().split('/').count() > components {
            return Err(Errno::EINVAL);
        }
        if let Some(folder) = &folder {
            if self.item(folder)?.kind() != Some(FileType::Directory) {
                return Err(Errno::ENOTDIR);
            }
        }
        Ok(path)
    }

    /// The [`target`](Self::target) of a new item, whose folder is made in
    /// the content folder if only the catalogue has it.
    fn new_path(&self, folder: u64, name: &OsStr, components: usize) -> Result<RelPath, Errno> {
        let path = self.target(folder, name, components)?;
        // Also what is online-only keeps its name.
        match self.item(&path) {
            Ok(_) => return Err(Errno::EEXIST),
            Err(error) if error.code() == Errno::ENOENT.code() => {}
            Err(error) => return Err(error),
        }
        let made = self.drive.tree().make_parents(&path);
        made.map_err(|error| io_errno(&error))?;
        Ok(path)
    }

    /// The local file or symlink at `path`, which can be removed or renamed.
    /// What is online-only stays, as nothing here would change.
    fn local_file(&self, path: &RelPath) -> Result<Stat, Errno> {
        match self.item(path)? {
            Item::Local(stat) => match file_type(&stat) {
                Some(FileType::Directory) => Err(Errno::EPERM),
                Some(_) => Ok(stat),
                None => Err(Errno::ENOENT),
            },
            Item::Listed(_) | Item::NoMedia => Err(Errno::EPERM),
        }
    }

    /// Takes the number of `path`, which no longer has its item.
    fn forget(&self, path: &RelPath) -> Option<Numbered> {
        let mut numbers = lock(&self.numbers);
        let numbered = numbers.by_path.remove(path)?;
        numbers.by_inode.remove(&numbered.inode);
        Some(numbered)
    }

    /// Removes a local file from the content folder. Nothing is removed on
    /// the server.
    fn unlink(&self, folder: u64, name: &OsStr) -> Result<(), Errno> {
        let path = self.child(folder, name)?;
        self.local_file(&path)?;
        let removed = self.drive.tree().remove_file(&path);
        removed.map_err(|error| io_errno(&error))?;
        self.forget(&path);
        self.drive.removed(&path);
        self.drive.save_numbers();
        Ok(())
    }

    /// Removes an empty folder that only this device has.
    fn remove_folder(&self, folder: u64, name: &OsStr) -> Result<(), Errno> {
        let path = self.child(folder, name)?;
        match self.item(&path)? {
            Item::Local(stat) if file_type(&stat) == Some(FileType::Directory) => {}
            // Only the server has it.
            Item::Listed(entry) if entry.kind == CatalogueKind::Folder => return Err(Errno::EPERM),
            _ => return Err(Errno::ENOTDIR),
        }
        let removed = self.drive.remove_folder(&path);
        removed.map_err(|error| io_errno(&error))?;
        self.forget(&path);
        self.drive.save_numbers();
        Ok(())
    }

    /// Renames a folder that only this device has, with all that is in it,
    /// over an empty one of that kind if `replace`.
    fn rename_folder(&self, from: &RelPath, to: &RelPath, replace: bool) -> Result<(), Errno> {
        match self.item(to) {
            Ok(_) if !replace => return Err(Errno::EEXIST),
            // A pipe or socket, which is not shown.
            Ok(item) if item.kind().is_none() => return Err(Errno::EEXIST),
            Ok(item) if item.kind() != Some(FileType::Directory) => return Err(Errno::ENOTDIR),
            Ok(_) => {}
            Err(error) if error.code() == Errno::ENOENT.code() => {}
            Err(error) => return Err(error),
        }
        if from == to {
            return Ok(());
        }
        let renamed = self.drive.rename_folder(from, to, replace);
        renamed.map_err(|error| io_errno(&error))?;
        // The numbers go with the folder and what is in it.
        let moved: Vec<_> = {
            let mut numbers = lock(&self.numbers);
            // Of what was at the target before.
            let replaced = numbers.by_path.keys();
            let replaced = replaced.filter(|p| *p == to || is_below(p, to));
            let replaced: Vec<_> = replaced.cloned().collect();
            for path in &replaced {
                if let Some(numbered) = numbers.by_path.remove(path) {
                    numbers.by_inode.remove(&numbered.inode);
                }
            }
            let paths = numbers.by_path.keys();
            let paths = paths.filter_map(|p| Some((p.clone(), p.moved(from, to)?)));
            paths.collect()
        };
        for (old, new) in moved {
            let Some(mut numbered) = self.forget(&old) else {
                continue;
            };
            self.drive.renumber(&old);
            numbered.listed = false;
            let mut numbers = lock(&self.numbers);
            numbers.by_inode.insert(numbered.inode, new.clone());
            numbers.by_path.insert(new.clone(), numbered);
            self.drive.number(&new, numbered);
        }
        self.drive.save_numbers();
        Ok(())
    }

    /// Renames a local file in the content folder, over what is at `to`, also
    /// an online-only file, which is not downloaded, or a folder that only
    /// this device has ([`rename_folder`](Self::rename_folder)). Nothing is
    /// renamed on the server.
    fn rename(
        &self,
        from: (u64, &OsStr),
        to: (u64, &OsStr),
        flags: RenameFlags,
    ) -> Result<(), Errno> {
        if !RenameFlags::RENAME_NOREPLACE.contains(flags) {
            return Err(Errno::EINVAL);
        }
        let replace = flags.is_empty();
        let from = self.child(from.0, from.1)?;
        if let Item::Local(stat) = self.item(&from)? {
            if file_type(&stat) == Some(FileType::Directory) {
                // A scan does not enter a folder any deeper.
                let to = self.target(to.0, to.1, MAX_DEPTH - 1)?;
                return self.rename_folder(&from, &to, replace);
            }
        }
        let source = self.local_file(&from)?;
        let to = self.target(to.0, to.1, MAX_DEPTH)?;
        match self.item(&to) {
            Ok(_) if !replace => return Err(Errno::EEXIST),
            Ok(item) if item.kind() == Some(FileType::Directory) => return Err(Errno::EISDIR),
            // Two names of one file: there is nothing to do.
            Ok(Item::Local(target))
                if (target.st_dev, target.st_ino) == (source.st_dev, source.st_ino) =>
            {
                return Ok(())
            }
            // A pipe or socket, which is not shown.
            Ok(item) if item.kind().is_none() => return Err(Errno::EEXIST),
            Ok(Item::NoMedia) => return Err(Errno::EPERM),
            Ok(_) => {}
            Err(error) if error.code() == Errno::ENOENT.code() => {}
            Err(error) => return Err(error),
        }
        // A symlink is not synced, so in the place of a file of the remote it
        // would fail every sync.
        if file_type(&source) != Some(FileType::RegularFile) && self.drive.has_remote_file(&to) {
            return Err(Errno::EPERM);
        }
        let tree = self.drive.tree();
        let renamed = tree
            .make_parents(&to)
            .and_then(|()| tree.rename(&from, &to, replace));
        renamed.map_err(|error| io_errno(&error))?;
        // The number goes with the file.
        let numbered = self.forget(&from);
        self.forget(&to);
        self.drive.removed(&from);
        self.drive.unhide(&to);
        if let Some(mut numbered) = numbered {
            numbered.listed = false;
            let mut numbers = lock(&self.numbers);
            numbers.by_inode.insert(numbered.inode, to.clone());
            numbers.by_path.insert(to.clone(), numbered);
            self.drive.number(&to, numbered);
        }
        self.drive.save_numbers();
        Ok(())
    }

    /// A new file, open with `access`.
    fn create(
        &self,
        folder: u64,
        name: &OsStr,
        mode: u32,
        access: OFlags,
    ) -> Result<(FileAttr, Opened), Errno> {
        let path = self.new_path(folder, name, MAX_DEPTH)?;
        // Before it is there, so that no download is renamed over it.
        let held = self.drive.tree().hold_open(&path);
        let file = self.drive.tree().create_file(&path, access, mode);
        let file = file.map_err(|error| io_errno(&error))?;
        self.drive.unhide(&path);
        Ok((self.attributes(&path)?, (file, Some(held))))
    }

    fn make_folder(&self, folder: u64, name: &OsStr, mode: u32) -> Result<FileAttr, Errno> {
        // A scan does not enter a folder any deeper.
        let path = self.new_path(folder, name, MAX_DEPTH - 1)?;
        // The remote still has a file there, so no folder could be synced.
        if self.drive.hidden(&path) {
            return Err(Errno::EPERM);
        }
        let made = self.drive.tree().create_folder(&path, mode);
        made.map_err(|error| io_errno(&error))?;
        self.attributes(&path)
    }

    /// The [`target`](Self::target) of a new name for a symlink, which is not
    /// synced, or for a file if `file`. No name that is shown is taken.
    fn link_path(&self, folder: u64, name: &OsStr, file: bool) -> Result<RelPath, Errno> {
        let path = self.target(folder, name, MAX_DEPTH)?;
        match self.item(&path) {
            Ok(_) => return Err(Errno::EEXIST),
            Err(error) if error.code() == Errno::ENOENT.code() => {}
            Err(error) => return Err(error),
        }
        // A symlink in the place of a file of the remote would fail every sync.
        if !file && self.drive.has_remote_file(&path) {
            return Err(Errno::EPERM);
        }
        let made = self.drive.tree().make_parents(&path);
        made.map_err(|error| io_errno(&error))?;
        Ok(path)
    }

    /// A new symlink to `target`, which is never followed here.
    fn symlink(&self, folder: u64, name: &OsStr, target: &Path) -> Result<FileAttr, Errno> {
        let path = self.link_path(folder, name, false)?;
        let made = self.drive.tree().symlink(&path, target);
        made.map_err(|error| io_errno(&error))?;
        self.attributes(&path)
    }

    /// Another name, with a number of its own, for the local file or symlink
    /// at `inode`. Nothing is made on the server because of it.
    fn link(&self, inode: u64, folder: u64, name: &OsStr) -> Result<FileAttr, Errno> {
        let from = self.path(inode)?.ok_or(Errno::EPERM)?;
        let source = self.local_file(&from)?;
        let file = file_type(&source) == Some(FileType::RegularFile);
        let to = self.link_path(folder, name, file)?;
        let linked = self.drive.tree().hard_link(&from, &to);
        linked.map_err(|error| io_errno(&error))?;
        self.drive.unhide(&to);
        self.attributes(&to)
    }

    /// Changes size, permissions, owner or times of a local item. `open` is
    /// the file of the handle that asks, if one does.
    fn change(&self, inode: u64, changes: &SetAttr, open: Option<&File>) -> Result<Changed, Errno> {
        let failed = |error: io::Error| io_errno(&error);
        let tree = self.drive.tree();
        let times = Timestamps {
            last_access: timespec(changes.atime),
            last_modification: timespec(changes.mtime),
        };
        let timed = changes.atime.is_some() || changes.mtime.is_some();
        let owned = changes.uid.is_some() || changes.gid.is_some();
        let Some(path) = self.path(inode)? else {
            // Of the drive's own folder, only the times.
            if changes.size.is_some() || changes.mode.is_some() || owned {
                return Err(Errno::EPERM);
            }
            if timed {
                tree.set_times(None, &times).map_err(failed)?;
            }
            return self.inode_attributes(inode).map(Changed::Done);
        };
        // Before looking, as for an open.
        let _held = changes.size.map(|_| tree.hold_open(&path));
        match self.item(&path)? {
            Item::Local(_) => {}
            Item::Listed(entry) if entry.kind == CatalogueKind::File && changes.size.is_some() => {
                return Ok(Changed::Download(path));
            }
            // Nothing is there to change, and no download is for this.
            _ => return Err(Errno::EPERM),
        }
        if let Some(size) = changes.size {
            match open {
                Some(file) => file.set_len(size),
                None => tree
                    .open_file(&path, OFlags::WRONLY)
                    .and_then(|file| file.set_len(size)),
            }
            .map_err(failed)?;
        }
        if let Some(mode) = changes.mode {
            tree.set_mode(&path, mode.bits().into()).map_err(failed)?;
        }
        if owned {
            let set = tree.set_owner(&path, changes.uid, changes.gid);
            set.map_err(failed)?;
        }
        if timed {
            tree.set_times(Some(&path), &times).map_err(failed)?;
        }
        self.inode_attributes(inode).map(Changed::Done)
    }

    /// The content file at `inode`, open with `access`, or the path to
    /// download it from.
    fn open(&self, inode: u64, access: OFlags) -> Result<Result<Opened, RelPath>, Errno> {
        let path = self.path(inode)?.ok_or(Errno::EISDIR)?;
        // Before looking, so that the file is not replaced or removed between
        // that and the reads. Dropped again if nothing local is opened.
        let held = self.drive.tree().hold_open(&path);
        match self.item(&path)? {
            Item::Local(_) => match self.drive.tree().open_file(&path, access) {
                Ok(file) => Ok(Ok((file, Some(held)))),
                Err(error) => Err(io_errno(&error)),
            },
            Item::Listed(entry) if entry.kind == CatalogueKind::File => Ok(Err(path)),
            Item::Listed(_) => Err(Errno::EISDIR),
            // Only the mount has it, so nothing written there is kept.
            Item::NoMedia if access != OFlags::RDONLY => Err(Errno::EPERM),
            Item::NoMedia => match File::open("/dev/null") {
                Ok(empty) => Ok(Ok((empty, None))),
                Err(error) => Err(io_errno(&error)),
            },
        }
    }
}

type Entries = Arc<Vec<(u64, FileType, String)>>;
/// An open file, with what keeps the core from replacing or removing it.
type Opened = (File, Option<Held>);

/// What the kernel has open.
#[derive(Default)]
struct Handles {
    last: AtomicU64,
    /// Each with the inode number it was opened as.
    files: Mutex<HashMap<u64, (u64, Arc<Opened>)>>,
    folders: Mutex<HashMap<u64, Entries>>,
}

impl Handles {
    fn next(&self) -> u64 {
        self.last.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn get(&self, handle: FileHandle) -> Option<Arc<Opened>> {
        let files = lock(&self.files);
        files.get(&handle.0).map(|(_, opened)| opened.clone())
    }

    /// Any handle of the file at `inode`.
    fn of(&self, inode: u64) -> Option<Arc<Opened>> {
        let files = lock(&self.files);
        let mut files = files.values();
        files.find_map(|(of, opened)| (*of == inode).then(|| opened.clone()))
    }

    /// Kept until the file is released, or the mount is gone.
    fn file(&self, inode: u64, file: File, held: Option<Held>) -> FileHandle {
        let handle = self.next();
        lock(&self.files).insert(handle, (inode, Arc::new((file, held))));
        FileHandle(handle)
    }
}

/// Fills as much as the file has: a short read would be its end.
fn read_at(file: &File, offset: u64, size: u32) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0; size as usize];
    let mut read = 0;
    while read < buffer.len() {
        match file.read_at(&mut buffer[read..], offset + read as u64) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    buffer.truncate(read);
    Ok(buffer)
}

/// Clears the flag of [`Mounted::alive`] when the last holder is dropped: the
/// session's thread and the thread for downloads, which end after the last
/// file or working directory in a lazily unmounted drive is closed.
struct Ending(Arc<AtomicBool>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Making special files is refused.
struct DriveFs {
    view: Arc<View>,
    handles: Arc<Handles>,
    downloads: mpsc::Sender<(RelPath, Caller, Waiting)>,
    guard: Arc<Guard>,
    /// Last, so that all else is dropped when it says that the mount ended.
    _ending: Arc<Ending>,
}

impl Filesystem for DriveFs {
    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let found = self.view.child(parent.0, name);
        match found.and_then(|path| self.view.attributes(&path)) {
            Ok(attributes) => reply.entry(&TTL, &attributes, Generation(0)),
            Err(error) => reply.error(error),
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        // The kernel does not say which handle asks.
        let found = self.view.inode_attributes(ino.0).or_else(|error| {
            let opened = self.handles.of(ino.0).ok_or(error)?;
            self.view.unnamed(ino.0, &opened.0)
        });
        match found {
            Ok(attributes) => reply.attr(&TTL, &attributes),
            Err(error) => reply.error(error),
        }
    }

    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        match self.view.space() {
            Ok(space) => reply.statfs(
                space.f_blocks,
                space.f_bfree,
                space.f_bavail,
                space.f_files,
                space.f_ffree,
                space.f_bsize as u32,
                space.f_namemax as u32,
                space.f_frsize as u32,
            ),
            Err(error) => reply.error(error),
        }
    }

    fn readlink(&self, _req: &Request, ino: INodeNo, reply: ReplyData) {
        let target = self.view.path(ino.0).and_then(|path| {
            let path = path.ok_or(Errno::EINVAL)?;
            let target = self.view.drive.tree().read_link(&path);
            target.map_err(|error| io_errno(&error))
        });
        match target {
            Ok(target) => reply.data(target.as_bytes()),
            Err(error) => reply.error(error),
        }
    }

    fn open(
        &self,
        req: &Request,
        ino: INodeNo,
        flags: OpenFlags,
        _kill_suid_gid: bool,
        reply: ReplyOpen,
    ) {
        let access = access(flags);
        match self.view.open(ino.0, access) {
            Ok(Ok((file, held))) => {
                reply.opened(self.handles.file(ino.0, file, held), FopenFlags::empty())
            }
            Ok(Err(_)) if looks_on(flags) => reply.error(Errno::EAGAIN),
            Ok(Err(path)) => {
                // Asked here, while the process waits for the answer.
                let caller = Caller::of(req.pid(), Some(flags.0));
                if self.guard.refuses(&caller) {
                    return reply.error(Errno::EPERM);
                }
                // The worker ends only after this is dropped, and a reply that
                // is dropped unsent answers with an error.
                let waiting = Waiting::Open(ino.0, access, reply);
                drop(self.downloads.send((path, caller, waiting)));
            }
            Err(error) => reply.error(error),
        }
    }

    fn create(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: Mode,
        umask: Mode,
        flags: OpenFlags,
        _kill_suid_gid: bool,
        _owner: Owner,
        _security_contexts: &[SecurityContext<'_>],
        reply: ReplyCreate,
    ) {
        let mode = u32::from(mode.bits() & !umask.bits());
        match self.view.create(parent.0, name, mode, access(flags)) {
            Ok((attributes, (file, held))) => reply.created(
                &TTL,
                &attributes,
                Generation(0),
                self.handles.file(attributes.ino.0, file, held),
                FopenFlags::empty(),
            ),
            Err(error) => reply.error(error),
        }
    }

    fn mkdir(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: Mode,
        umask: Mode,
        _owner: Owner,
        _security_contexts: &[SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        let mode = u32::from(mode.bits() & !umask.bits());
        match self.view.make_folder(parent.0, name, mode) {
            Ok(attributes) => reply.entry(&TTL, &attributes, Generation(0)),
            Err(error) => reply.error(error),
        }
    }

    fn setattr(
        &self,
        req: &Request,
        ino: INodeNo,
        changes: SetAttr,
        fh: Option<FileHandle>,
        _kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        let open = fh.and_then(|fh| self.handles.get(fh));
        let open = open.as_ref().map(|opened| &opened.0);
        // `ftruncate` of a file that was removed or replaced while open.
        if let (Some(file), Some(size), Err(_)) = (open, changes.size, self.view.path(ino.0)) {
            let changed = file.set_len(size).map_err(|error| io_errno(&error));
            return match changed.and_then(|()| self.view.unnamed(ino.0, file)) {
                Ok(attributes) => reply.attr(&TTL, &attributes),
                Err(error) => reply.error(error),
            };
        }
        match self.view.change(ino.0, &changes, open) {
            Ok(Changed::Done(attributes)) => reply.attr(&TTL, &attributes),
            Ok(Changed::Download(path)) => {
                // As for an open.
                let caller = Caller::of(req.pid(), None);
                if self.guard.refuses(&caller) {
                    return reply.error(Errno::EPERM);
                }
                let waiting = Waiting::Change(ino.0, Box::new(changes), reply);
                drop(self.downloads.send((path, caller, waiting)));
            }
            Err(error) => reply.error(error),
        }
    }

    fn write(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        match self
            .handles
            .get(fh)
            .map(|opened| opened.0.write_all_at(data, offset))
        {
            Some(Ok(())) => reply.written(data.len() as u32),
            Some(Err(error)) => reply.error(io_errno(&error)),
            None => reply.error(Errno::EBADF),
        }
    }

    /// Nothing is kept back: each write is in the content file already.
    fn flush(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _lock_owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn fsync(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        datasync: bool,
        reply: ReplyEmpty,
    ) {
        let synced = self.handles.get(fh).map(|opened| match datasync {
            true => opened.0.sync_data(),
            false => opened.0.sync_all(),
        });
        match synced {
            Some(Ok(())) => reply.ok(),
            Some(Err(error)) => reply.error(io_errno(&error)),
            None => reply.error(Errno::EBADF),
        }
    }

    fn fsyncdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        let synced = self.view.path(ino.0).and_then(|path| {
            let synced = self.view.drive.tree().sync_dir(path.as_ref());
            synced.map_err(|error| io_errno(&error))
        });
        match synced {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    fn mknod(
        &self,
        _req: &Request,
        _parent: INodeNo,
        _name: &OsStr,
        _kind: FileType,
        _mode: Mode,
        _umask: Mode,
        _rdev: u32,
        _owner: Owner,
        _security_contexts: &[SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        reply.error(Errno::EPERM);
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        match self.view.unlink(parent.0, name) {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        match self.view.remove_folder(parent.0, name) {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: RenameFlags,
        _owner: Option<Owner>,
        reply: ReplyEmpty,
    ) {
        let renamed = self
            .view
            .rename((parent.0, name), (newparent.0, newname), flags);
        match renamed {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    fn link(
        &self,
        _req: &Request,
        ino: INodeNo,
        newparent: INodeNo,
        newname: &OsStr,
        reply: ReplyEntry,
    ) {
        match self.view.link(ino.0, newparent.0, newname) {
            Ok(attributes) => reply.entry(&TTL, &attributes, Generation(0)),
            Err(error) => reply.error(error),
        }
    }

    fn symlink(
        &self,
        _req: &Request,
        parent: INodeNo,
        link_name: &OsStr,
        target: &Path,
        _owner: Owner,
        _security_contexts: &[SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        match self.view.symlink(parent.0, link_name, target) {
            Ok(attributes) => reply.entry(&TTL, &attributes, Generation(0)),
            Err(error) => reply.error(error),
        }
    }

    fn read(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let file = self.handles.get(fh);
        match file.map(|opened| read_at(&opened.0, offset, size)) {
            Some(Ok(content)) => reply.data(&content),
            Some(Err(error)) => reply.error(io_errno(&error)),
            None => reply.error(Errno::EBADF),
        }
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        lock(&self.handles.files).remove(&fh.0);
        reply.ok();
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        // Taken once, so that the offsets of one reading stay right.
        match self.view.entries(ino.0) {
            Ok(entries) => {
                let handle = self.handles.next();
                lock(&self.handles.folders).insert(handle, Arc::new(entries));
                reply.opened(FileHandle(handle), FopenFlags::empty());
            }
            Err(error) => reply.error(error),
        }
    }

    fn readdir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let Some(entries) = lock(&self.handles.folders).get(&fh.0).cloned() else {
            return reply.error(Errno::EBADF);
        };
        let skip = usize::try_from(offset).unwrap_or(usize::MAX);
        for (at, (inode, kind, name)) in entries.iter().enumerate().skip(skip) {
            if reply.add(INodeNo(*inode), at as u64 + 1, *kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn releasedir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        reply: ReplyEmpty,
    ) {
        lock(&self.handles.folders).remove(&fh.0);
        reply.ok();
    }
}

/// What the mount shows, without a mount. The tests of a real one are in
/// `tests/mount.rs`.
#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    use rustix::io::Errno as Os;

    use super::*;
    use crate::drive::ItemState;
    use crate::support::MockRemote;

    #[test]
    fn only_a_dead_mount_of_this_file_system_is_detached() {
        let table = br"22 1 0:21 / / rw shared:1 - ext4 /dev/sda rw
40 22 0:40 / /home/a/Nextcloud\0402 rw,nosuid shared:2 master:1 - fuse.tuna-clouddrive tuna-clouddrive rw
41 22 0:41 / /home/a/Nextcloud rw - fuse.sshfs sshfs rw
42 22 0:42 / /home/a/Stacked rw - fuse.tuna-clouddrive tuna-clouddrive rw
43 42 0:43 / /home/a/Stacked rw - tmpfs tmpfs rw
44 22 0:44 / /home/a/back\134slash rw - fuse.tuna-clouddrive tuna-clouddrive rw
";
        let dead = |_: &Path| Err(io::Error::from_raw_os_error(Os::NOTCONN.raw_os_error()));
        let is = |root: &str| is_dead_own_mount(table, Path::new(root), dead);
        assert!(is("/home/a/Nextcloud 2"));
        assert!(is("/home/a/back\\slash"));
        // Another file system, also one on top of ours, and no mount at all.
        for root in ["/home/a/Nextcloud", "/home/a/Stacked", "/home/a", "/", "/x"] {
            let untouched = |_: &Path| panic!("{root} was accessed");
            assert!(!is_dead_own_mount(table, Path::new(root), untouched));
        }
        // Ours, but it answers, or fails for another reason.
        let root = Path::new("/home/a/Nextcloud 2");
        assert!(!is_dead_own_mount(table, root, |_| Ok(())));
        let denied = |_: &Path| Err(io::ErrorKind::PermissionDenied.into());
        assert!(!is_dead_own_mount(table, root, denied));
    }

    struct Fixture {
        view: View,
        remote: Arc<MockRemote>,
        content: PathBuf,
        _dir: tempfile::TempDir,
    }

    fn fixture(files: &[(&str, &str)]) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let (public, content) = (dir.path().join("public"), dir.path().join("content"));
        fs::create_dir(&public).unwrap();
        fs::create_dir(&content).unwrap();
        let remote = MockRemote::with(files);
        let store = dir.path().join("store.json");
        let drive = Drive::with_content_folder(&public, &content, remote.clone(), &store, "mock");
        let drive = Arc::new(drive.unwrap());
        drive.refresh(&|_| {}).unwrap();
        Fixture {
            view: View::new(drive),
            remote,
            content,
            _dir: dir,
        }
    }

    impl Fixture {
        /// A new drive and view on the same folders, as after a restart.
        fn restart(&mut self) {
            let base = self.content.parent().unwrap();
            let store = base.join("store.json");
            let drive = Drive::with_content_folder(
                &base.join("public"),
                &self.content,
                self.remote.clone(),
                &store,
                "mock",
            );
            self.view = View::new(Arc::new(drive.unwrap()));
        }

        fn stat(&self, path: &str) -> Result<FileAttr, i32> {
            let attributes = self.view.attributes(&RelPath::new(path).unwrap());
            attributes.map_err(|error| error.code())
        }

        fn names(&self, inode: u64) -> Vec<String> {
            let entries = self.view.entries(inode).unwrap();
            let names = entries.into_iter().map(|(_, _, name)| name);
            names.skip(2).collect()
        }
    }

    #[test]
    fn the_content_folder_comes_before_the_catalogue() {
        let fixture = fixture(&[("a.txt", "one"), ("docs/b.txt", "two"), ("c", "three")]);
        fs::create_dir(fixture.content.join("docs")).unwrap();
        fs::write(fixture.content.join("docs/local"), "mine").unwrap();
        fs::write(fixture.content.join("a.txt"), "changed here").unwrap();
        std::os::unix::fs::symlink("a.txt", fixture.content.join("link")).unwrap();
        fs::write(fixture.content.join(".tuna-clouddrive-1-2.tmp"), "").unwrap();
        let socket = fixture.content.join("c");
        let _socket = std::os::unix::net::UnixListener::bind(socket).unwrap();

        // A socket is not shown, and still takes the name.
        assert_eq!(fixture.names(ROOT), [".nomedia", "a.txt", "docs", "link"]);
        assert_eq!(fixture.stat("c"), Err(Os::NOENT.raw_os_error()));
        let temporary = OsStr::new(".tuna-clouddrive-1-2.tmp");
        assert!(fixture.view.child(ROOT, temporary).is_err());
        assert_eq!(fixture.stat("a.txt").unwrap().size, 12);
        assert_eq!(fixture.stat("link").unwrap().kind, FileType::Symlink);
        let docs = fixture.stat("docs").unwrap().ino.0;
        assert_eq!(fixture.names(docs), ["b.txt", "local"]);
        assert_eq!(fixture.stat("docs/b.txt").unwrap().size, 3);
        assert_eq!(fixture.remote.fetches(), 0);
    }

    #[test]
    fn an_unknown_size_is_an_io_error_and_not_0() {
        let fixture = fixture(&[("empty", "")]);
        fixture.remote.write("a.txt", "one");
        fixture.remote.omit_metadata("a.txt");
        fixture.view.drive.refresh(&|_| {}).unwrap();
        assert_eq!(fixture.names(ROOT), [".nomedia", "a.txt", "empty"]);
        assert_eq!(fixture.stat("a.txt"), Err(Os::IO.raw_os_error()));
        assert_eq!(fixture.stat("empty").unwrap().size, 0);
    }

    #[test]
    fn inode_numbers_stay_while_mounted() {
        let fixture = fixture(&[("a.txt", "one")]);
        let number = |path| fixture.stat(path).unwrap().ino.0;
        let listed = fixture
            .view
            .drive
            .listed(&RelPath::new("a.txt").unwrap())
            .unwrap();
        assert_eq!(number("a.txt"), listed.inode);
        fixture.view.drive.open("a.txt", &|_| {}).unwrap();
        assert_eq!(number("a.txt"), listed.inode);

        fs::write(fixture.content.join("new"), "local only").unwrap();
        let new = number("new");
        assert!(new > ROOT && new != listed.inode);
        // Still the same once it is uploaded and listed.
        fixture.view.drive.sync(&|_| {}).unwrap();
        fixture.view.drive.refresh(&|_| {}).unwrap();
        assert_eq!(number("new"), new);

        // Another kind of item at the path is another item.
        fs::remove_file(fixture.content.join("new")).unwrap();
        fs::create_dir(fixture.content.join("new")).unwrap();
        assert_ne!(number("new"), new);
        assert_eq!(
            fixture.view.inode_attributes(new).map_err(|e| e.code()),
            Err(Os::NOENT.raw_os_error())
        );
    }

    #[test]
    fn nomedia_exists_in_the_mount_only_and_is_never_uploaded() {
        let mut fixture = fixture(&[("docs/a.txt", "one")]);
        assert_eq!(fixture.names(ROOT), [".nomedia", "docs"]);
        let shown = fixture.stat(".nomedia").unwrap();
        assert_eq!((shown.size, shown.perm), (0, 0o400));
        let mut content = Vec::new();
        let opened = fixture.view.open(shown.ino.0, OFlags::RDONLY).ok().unwrap();
        opened.unwrap().0.read_to_end(&mut content).unwrap();
        assert!(content.is_empty());
        // Only at the root.
        let docs = fixture.stat("docs").unwrap().ino.0;
        assert_eq!(fixture.names(docs), ["a.txt"]);

        fixture.view.drive.sync(&|_| {}).unwrap();
        assert_eq!(fixture.remote.paths(), ["docs/a.txt"]);
        assert_eq!(fs::read_dir(&fixture.content).unwrap().count(), 0);
        let listed = fixture.view.drive.catalogue();
        assert!(listed.iter().all(|entry| entry.path != ".nomedia"));
        fixture.restart();
        assert_eq!(fixture.stat(".nomedia").unwrap().ino, shown.ino);
    }

    #[test]
    fn a_real_nomedia_file_takes_the_place_of_the_empty_one() {
        for local in [false, true] {
            let fixture = fixture(&[]);
            let empty = fixture.stat(".nomedia").unwrap().ino.0;
            if local {
                fs::write(fixture.content.join(".nomedia"), "mine").unwrap();
            } else {
                fixture.remote.write(".nomedia", "mine");
                fixture.view.drive.refresh(&|_| {}).unwrap();
            }
            assert_eq!(fixture.names(ROOT), [".nomedia"]);
            let real = fixture.stat(".nomedia").unwrap();
            assert_eq!(real.size, 4, "{local}");
            assert_ne!(real.ino.0, empty);
            assert!(fixture.view.inode_attributes(empty).is_err());
        }
    }

    #[test]
    fn only_an_open_that_starts_a_download_asks_to() {
        let fixture = fixture(&[("a.txt", "one"), ("b.txt", "two")]);
        let drive = &fixture.view.drive;
        let asked = std::cell::Cell::new(0);
        let open = |path: &str, admit: bool| {
            let ask = || {
                asked.set(asked.get() + 1);
                admit
            };
            drive.open_within(path, &|_| {}, &ask).map(drop)
        };
        let error = open("a.txt", false).unwrap_err();
        assert_eq!(errno(&error).code(), Os::AGAIN.raw_os_error());
        assert_eq!(fixture.remote.fetches(), 0);
        assert_eq!(drive.state("a.txt").unwrap(), ItemState::OnlineOnly);
        open("a.txt", true).unwrap();
        // Local by now, as after a wait in the queue.
        open("a.txt", false).unwrap();
        // Offline, no download starts.
        fixture.remote.set_offline(true);
        assert!(open("b.txt", true).is_err());
        assert_eq!(asked.get(), 2);
        // Neither Pin nor open outside a mount asks.
        fixture.remote.set_offline(false);
        drive.pin("b.txt", &|_| {}).unwrap();
        assert_eq!(fixture.remote.fetches(), 2);
    }

    #[test]
    fn only_an_online_only_file_is_downloaded_to_open_it() {
        let fixture = fixture(&[("a.txt", "one")]);
        let inode = fixture.stat("a.txt").unwrap().ino.0;
        let path = fixture
            .view
            .open(inode, OFlags::RDONLY)
            .map(Result::unwrap_err);
        assert_eq!(path.map(|p| p.as_str().to_owned()).ok().unwrap(), "a.txt");

        fixture.remote.set_offline(true);
        let error = fixture.view.drive.open("a.txt", &|_| {}).unwrap_err();
        assert_eq!(errno(&error).code(), Os::NETUNREACH.raw_os_error());
        assert_eq!(fs::read_dir(&fixture.content).unwrap().count(), 0);

        fs::write(fixture.content.join("a.txt"), "here").unwrap();
        let mut content = String::new();
        let mut file = fixture
            .view
            .open(inode, OFlags::RDONLY)
            .ok()
            .unwrap()
            .unwrap()
            .0;
        file.read_to_string(&mut content).unwrap();
        assert_eq!(content, "here");
    }

    fn code<T>(result: Result<T, Errno>) -> Option<i32> {
        result.err().map(|error| error.code())
    }

    fn sized(size: u64) -> SetAttr {
        let mut changes = SetAttr::default();
        changes.size = Some(size);
        changes
    }

    #[test]
    fn making_takes_no_name_that_is_taken_or_forbidden() {
        let fixture = fixture(&[("a.txt", "one"), ("docs/b.txt", "two")]);
        let view = &fixture.view;
        let create =
            |folder, name: &str| code(view.create(folder, OsStr::new(name), 0o600, OFlags::WRONLY));
        let folder = |folder, name: &str| code(view.make_folder(folder, OsStr::new(name), 0o700));
        let docs = fixture.stat("docs").unwrap().ino.0;
        let exists = Some(Os::EXIST.raw_os_error());
        // Online-only, so nothing is there yet.
        assert_eq!(create(ROOT, "a.txt"), exists);
        assert_eq!(create(docs, "b.txt"), exists);
        assert_eq!(folder(ROOT, "docs"), exists);
        assert_eq!(folder(ROOT, ".nomedia"), exists);
        for name in [".Trash", ".Trash-1000"] {
            assert_eq!(create(ROOT, name), Some(Os::PERM.raw_os_error()));
            assert_eq!(folder(ROOT, name), Some(Os::PERM.raw_os_error()));
        }
        let temporary = create(ROOT, ".tuna-clouddrive-1-2.tmp");
        assert_eq!(temporary, Some(Os::INVAL.raw_os_error()));
        assert_eq!(fs::read_dir(&fixture.content).unwrap().count(), 0);

        // Only the server has `docs`: it is made here first.
        assert_eq!(create(docs, "new"), None);
        assert!(fixture.content.join("docs/new").is_file());
        assert_eq!(folder(docs, ".Trash"), None);
        assert_eq!(fixture.remote.fetches(), 0);
    }

    fn symlinked(fixture: &Fixture, folder: u64, name: &str, target: &str) -> Option<i32> {
        let made = fixture
            .view
            .symlink(folder, OsStr::new(name), Path::new(target));
        code(made)
    }

    fn linked(fixture: &Fixture, from: &str, folder: u64, name: &str) -> Option<i32> {
        let inode = fixture.stat(from).unwrap().ino.0;
        code(fixture.view.link(inode, folder, OsStr::new(name)))
    }

    #[test]
    fn a_symlink_is_made_in_the_content_folder_and_not_synced() {
        let fixture = fixture(&[("a.txt", "one"), ("docs/b.txt", "two")]);
        let docs = fixture.stat("docs").unwrap().ino.0;
        // Any target, and a server folder is made first.
        assert_eq!(symlinked(&fixture, docs, "link", "/no/../where"), None);
        let link = fixture.content.join("docs/link");
        assert_eq!(fs::read_link(link).unwrap(), Path::new("/no/../where"));
        assert_eq!(fixture.stat("docs/link").unwrap().kind, FileType::Symlink);
        synced(&fixture);
        assert_eq!(fixture.remote.paths(), ["a.txt", "docs/b.txt"]);
        assert_eq!(fixture.remote.fetches(), 0);
    }

    #[test]
    fn links_take_no_name_that_is_taken_or_forbidden() {
        let fixture = fixture(&[("a", "one"), ("gone", "two"), ("docs/b", "three")]);
        fixture.view.drive.open("gone", &|_| {}).unwrap();
        assert_eq!(remove(&fixture, ROOT, "gone"), None);
        fs::write(fixture.content.join("local"), "mine").unwrap();
        fs::create_dir(fixture.content.join("mine")).unwrap();
        assert_eq!(symlinked(&fixture, ROOT, "link", "local"), None);
        let error = |error: Os| Some(error.raw_os_error());
        for name in ["a", "docs", "local", "link", ".nomedia"] {
            let result = symlinked(&fixture, ROOT, name, "x");
            assert_eq!(result, error(Os::EXIST), "{name}");
            for from in ["local", "link"] {
                let result = linked(&fixture, from, ROOT, name);
                assert_eq!(result, error(Os::EXIST), "{from} {name}");
            }
        }
        for name in ["gone", ".Trash"] {
            let result = symlinked(&fixture, ROOT, name, "x");
            assert_eq!(result, error(Os::PERM), "{name}");
            let result = linked(&fixture, "link", ROOT, name);
            assert_eq!(result, error(Os::PERM), "{name}");
        }
        assert_eq!(linked(&fixture, "local", ROOT, ".Trash"), error(Os::PERM));
        // Online-only, a folder and what only the mount has.
        for from in ["a", "docs", "mine", ".nomedia"] {
            let result = linked(&fixture, from, ROOT, "new");
            assert_eq!(result, error(Os::PERM), "{from}");
        }
        assert!(!fixture.content.join("new").exists());
        assert_eq!(fixture.remote.fetches(), 1);
    }

    #[test]
    fn a_hard_link_is_another_name_with_its_own_number() {
        let mut fixture = fixture(&[("docs/b.txt", "two")]);
        let docs = fixture.stat("docs").unwrap().ino.0;
        let temporary = ".goutputstream-ABC123";
        drop(made(&fixture, temporary, "sent"));
        assert_eq!(linked(&fixture, temporary, docs, "sent"), None);
        let (old, new) = (fixture.stat(temporary), fixture.stat("docs/sent"));
        let (old, new) = (old.unwrap(), new.unwrap());
        assert_ne!(old.ino, new.ino);
        assert_eq!((old.nlink, new.nlink), (2, 2));
        assert_eq!(remove(&fixture, ROOT, temporary), None);
        assert_eq!(fixture.stat("docs/sent").unwrap().nlink, 1);
        synced(&fixture);
        assert_eq!(fixture.remote.paths(), ["docs/b.txt", "docs/sent"]);
        assert_eq!(fixture.remote.read("docs/sent").as_deref(), Some("sent"));
        fixture.remote.set_offline(true);
        fixture.restart();
        assert_eq!(fixture.stat("docs/sent").unwrap().ino, new.ino);
    }

    #[test]
    fn a_hard_link_takes_a_hidden_name() {
        let fixture = fixture(&[("a", "one")]);
        fixture.view.drive.open("a", &|_| {}).unwrap();
        assert_eq!(remove(&fixture, ROOT, "a"), None);
        drop(made(&fixture, "new", "mine"));
        assert_eq!(linked(&fixture, "new", ROOT, "a"), None);
        assert_eq!(fixture.names(ROOT), [".nomedia", "a", "new"]);
        synced(&fixture);
        assert_eq!(fixture.remote.read("a").as_deref(), Some("mine"));
    }

    /// An open handle keeps both names of its file, whenever the second was
    /// made and also once the name it was opened by is gone.
    #[test]
    fn an_open_file_stays_protected_under_every_name() {
        for open_first in [true, false] {
            let fixture = fixture(&[]);
            let drive = &fixture.view.drive;
            let written = made(&fixture, "a", "mine");
            let written = open_first.then_some(written);
            assert_eq!(linked(&fixture, "a", ROOT, "b"), None);
            let opened = written.unwrap_or_else(|| {
                let inode = fixture.stat("a").unwrap().ino.0;
                let opened = fixture.view.open(inode, OFlags::WRONLY).ok().unwrap();
                opened.ok().unwrap()
            });
            synced(&fixture);
            assert_eq!(remove(&fixture, ROOT, "a"), None);
            fixture.remote.write("b", "theirs");
            let refused = drive.free_up_space("b", &|_| {});
            assert!(refused.is_err(), "{open_first}");
            synced(&fixture);
            assert_eq!(local(&fixture, "b").as_deref(), Some("mine"));
            opened.0.write_all_at(b"more", 0).unwrap();
            assert_eq!(local(&fixture, "b").as_deref(), Some("more"));
            drop(opened);
            synced(&fixture);
            synced(&fixture);
            assert_eq!(local(&fixture, "b").as_deref(), Some("theirs"));
            let copy = fixture.remote.read("b (conflicted copy)");
            assert_eq!(copy.as_deref(), Some("more"), "{open_first}");
        }
    }

    /// A sync and Free up space replace or remove one name, and never write
    /// the file that the other name has too.
    #[test]
    fn a_sync_of_one_name_leaves_the_content_of_the_other() {
        let fixture = fixture(&[]);
        drop(made(&fixture, "a", "mine"));
        assert_eq!(linked(&fixture, "a", ROOT, "b"), None);
        synced(&fixture);
        fixture.remote.write("a", "theirs");
        synced(&fixture);
        assert_eq!(local(&fixture, "a").as_deref(), Some("theirs"));
        assert_eq!(local(&fixture, "b").as_deref(), Some("mine"));
        assert_eq!(linked(&fixture, "b", ROOT, "c"), None);
        synced(&fixture);
        fixture.view.drive.free_up_space("b", &|_| {}).unwrap();
        assert_eq!(local(&fixture, "b"), None);
        assert_eq!(local(&fixture, "c").as_deref(), Some("mine"));
    }

    #[test]
    fn a_new_file_is_held_from_before_it_is_there() {
        let fixture = fixture(&[]);
        let name = OsStr::new("new");
        let (attributes, opened) = fixture
            .view
            .create(ROOT, name, 0o640, OFlags::WRONLY)
            .ok()
            .unwrap();
        assert_eq!(attributes.perm, 0o640);
        let tree = fixture.view.drive.tree();
        let path = RelPath::new("new").unwrap();
        assert!(tree.is_open(&path));
        drop(opened);
        assert!(!tree.is_open(&path));
    }

    #[test]
    fn changing_an_online_only_file_needs_a_download_only_for_its_size() {
        let fixture = fixture(&[("a.txt", "one"), ("docs/b.txt", "two")]);
        let view = &fixture.view;
        let inode = fixture.stat("a.txt").unwrap().ino.0;
        let path = match view.change(inode, &sized(0), None) {
            Ok(Changed::Download(path)) => path,
            _ => panic!("no download asked for"),
        };
        assert_eq!(path.as_str(), "a.txt");
        let mut mode = SetAttr::default();
        mode.mode = Some(Mode::from_bits_truncate(0o700));
        let mut times = SetAttr::default();
        times.mtime = Some(TimeOrNow::Now);
        let docs = fixture.stat("docs").unwrap().ino.0;
        for (inode, changes) in [(inode, &mode), (inode, &times), (docs, &mode)] {
            let refused = code(view.change(inode, changes, None));
            assert_eq!(refused, Some(Os::PERM.raw_os_error()));
        }
        assert_eq!(fixture.remote.fetches(), 0);
        assert_eq!(fs::read_dir(&fixture.content).unwrap().count(), 0);
    }

    #[test]
    fn size_mode_and_times_of_a_local_file_change_in_the_content_folder() {
        let fixture = fixture(&[]);
        let file = fixture.content.join("a.txt");
        fs::write(&file, "content").unwrap();
        let inode = fixture.stat("a.txt").unwrap().ino.0;
        let mut changes = sized(3);
        changes.mode = Some(Mode::from_bits_truncate(0o4400));
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        changes.mtime = Some(TimeOrNow::SpecificTime(at));
        assert!(fixture.view.change(inode, &changes, None).is_ok());
        let metadata = fs::metadata(&file).unwrap();
        assert_eq!(metadata.mode() & 0o7777, 0o400);
        assert_eq!(metadata.modified().unwrap(), at);
        assert_eq!(fs::read_to_string(&file).unwrap(), "con");
    }

    #[test]
    fn a_change_of_a_local_item_shows_in_its_attributes() {
        let fixture = fixture(&[]);
        let file = fixture.content.join("a.txt");
        fs::write(&file, "content").unwrap();
        let inode = fixture.stat("a.txt").unwrap().ino.0;
        let mut changes = SetAttr::default();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        changes.atime = Some(TimeOrNow::SpecificTime(at));
        // To the owner it has: all that one may do without privileges.
        let metadata = fs::metadata(&file).unwrap();
        changes.uid = Some(metadata.uid());
        changes.gid = Some(metadata.gid());
        let shown = match fixture.view.change(inode, &changes, None) {
            Ok(Changed::Done(shown)) => shown,
            _ => panic!("not changed"),
        };
        let metadata = fs::metadata(&file).unwrap();
        assert_eq!(shown.atime, at);
        assert_eq!(shown.mtime, metadata.modified().unwrap());
        let changed = time(metadata.ctime(), metadata.ctime_nsec() as u32);
        assert_eq!(shown.ctime, changed);
        assert_eq!((shown.uid, shown.gid), (metadata.uid(), metadata.gid()));
    }

    #[test]
    fn the_owner_shown_is_the_content_files() {
        let fixture = fixture(&[]);
        fs::write(fixture.content.join("a.txt"), "content").unwrap();
        let path = RelPath::new("a.txt").unwrap();
        let mut stat = fixture.view.drive.tree().stat(&path).unwrap().unwrap();
        // Another group needs a user that has two.
        stat.st_uid += 1;
        stat.st_gid += 2;
        let shown = local_attr(2, FileType::RegularFile, &stat);
        assert_eq!((shown.uid, shown.gid), (stat.st_uid, stat.st_gid));
    }

    #[test]
    fn the_space_is_that_of_the_content_folder() {
        let fixture = fixture(&[]);
        let shown = fixture.view.space().ok().unwrap();
        let content = rustix::fs::statvfs(&fixture.content).unwrap();
        assert!(shown.f_blocks > 0);
        assert_eq!(shown.f_blocks, content.f_blocks);
    }

    fn remove(fixture: &Fixture, folder: u64, name: &str) -> Option<i32> {
        code(fixture.view.unlink(folder, OsStr::new(name)))
    }

    fn renamed(fixture: &Fixture, from: (u64, &str), to: (u64, &str)) -> Option<i32> {
        flagged(fixture, from, to, RenameFlags::empty())
    }

    fn flagged(
        fixture: &Fixture,
        from: (u64, &str),
        to: (u64, &str),
        flags: RenameFlags,
    ) -> Option<i32> {
        let from = (from.0, OsStr::new(from.1));
        let to = (to.0, OsStr::new(to.1));
        code(fixture.view.rename(from, to, flags))
    }

    /// A new file made through the view, held open until the result is dropped.
    fn made(fixture: &Fixture, name: &str, content: &str) -> Opened {
        let name = OsStr::new(name);
        let made = fixture.view.create(ROOT, name, 0o600, OFlags::WRONLY);
        let (_, opened) = made.ok().unwrap();
        opened.0.write_all_at(content.as_bytes(), 0).unwrap();
        opened
    }

    fn synced(fixture: &Fixture) {
        let report = fixture.view.drive.sync(&|_| {}).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
    }

    fn local(fixture: &Fixture, name: &str) -> Option<String> {
        fs::read_to_string(fixture.content.join(name)).ok()
    }

    #[test]
    fn a_removed_name_stays_hidden_until_the_remote_changes() {
        let mut fixture = fixture(&[("a.txt", "one"), ("docs/b.txt", "two")]);
        fixture.view.drive.open("a.txt", &|_| {}).unwrap();
        let number = fixture.stat("a.txt").unwrap().ino.0;
        assert_eq!(remove(&fixture, ROOT, "a.txt"), None);
        assert_eq!(local(&fixture, "a.txt"), None);
        assert_eq!(fixture.names(ROOT), [".nomedia", "docs"]);
        assert_eq!(fixture.stat("a.txt"), Err(Os::NOENT.raw_os_error()));
        assert!(fixture.view.inode_attributes(number).is_err());
        synced(&fixture);
        fixture.remote.set_offline(true);
        fixture.restart();
        assert_eq!(fixture.names(ROOT), [".nomedia", "docs"]);
        assert_eq!(fixture.remote.read("a.txt").as_deref(), Some("one"));

        fixture.remote.set_offline(false);
        fixture.remote.write("a.txt", "changed there");
        fixture.view.drive.refresh(&|_| {}).unwrap();
        assert_eq!(fixture.names(ROOT), [".nomedia", "a.txt", "docs"]);
        assert_ne!(fixture.stat("a.txt").unwrap().ino.0, number);
    }

    /// Removes `from`, or renames it to `to`, while the next upload runs.
    fn during_upload(fixture: &Fixture, from: &'static str, to: Option<&'static str>) {
        let drive = fixture.view.drive.clone();
        fixture.remote.during_next_upload(move || {
            let view = View::new(drive);
            let from = (ROOT, OsStr::new(from));
            let done = match to {
                Some(to) => view.rename(from, (ROOT, OsStr::new(to)), RenameFlags::empty()),
                None => view.unlink(from.0, from.1),
            };
            assert!(done.is_ok());
        });
    }

    #[test]
    fn no_folder_takes_a_hidden_name() {
        let fixture = fixture(&[("a", "one"), ("b", "two")]);
        for name in ["a", "b"] {
            fixture.view.drive.open(name, &|_| {}).unwrap();
        }
        assert_eq!(remove(&fixture, ROOT, "a"), None);
        assert_eq!(renamed(&fixture, (ROOT, "b"), (ROOT, "c")), None);
        for name in ["a", "b"] {
            let made = fixture.view.make_folder(ROOT, OsStr::new(name), 0o700);
            assert_eq!(code(made), Some(Os::PERM.raw_os_error()), "{name}");
        }
        synced(&fixture);
        synced(&fixture);
        assert_eq!(fixture.names(ROOT), [".nomedia", "c"]);
    }

    #[test]
    fn no_symlink_takes_the_name_of_a_server_file() {
        let fixture = fixture(&[("a", "one"), ("b", "two"), ("c", "three")]);
        for name in ["b", "c"] {
            fixture.view.drive.open(name, &|_| {}).unwrap();
        }
        assert_eq!(remove(&fixture, ROOT, "c"), None);
        std::os::unix::fs::symlink("target", fixture.content.join("link")).unwrap();
        // Online-only, local and hidden.
        for name in ["a", "b", "c"] {
            let result = renamed(&fixture, (ROOT, "link"), (ROOT, name));
            assert_eq!(result, Some(Os::PERM.raw_os_error()), "{name}");
        }
        assert_eq!(renamed(&fixture, (ROOT, "link"), (ROOT, "free")), None);
        synced(&fixture);
    }

    #[test]
    fn a_name_freed_during_its_upload_stays_hidden() {
        for to in [None, Some("z")] {
            // An edit of a synced file, and the first upload of a new one.
            for name in ["a", "new"] {
                let fixture = fixture(&[("a", "one")]);
                if name == "a" {
                    fixture.view.drive.open(name, &|_| {}).unwrap();
                    fs::write(fixture.content.join(name), "edited").unwrap();
                } else {
                    drop(made(&fixture, name, "edited"));
                }
                during_upload(&fixture, name, to);
                synced(&fixture);
                synced(&fixture);
                assert_eq!(fixture.remote.read(name).as_deref(), Some("edited"));
                assert_eq!(fixture.stat(name), Err(Os::NOENT.raw_os_error()), "{to:?}");
                fixture.remote.write(name, "changed there");
                synced(&fixture);
                assert!(fixture.stat(name).is_ok(), "{name} {to:?}");
            }
        }
    }

    #[test]
    fn another_devices_file_shows_after_a_failed_first_upload() {
        let fixture = fixture(&[]);
        drop(made(&fixture, "new", "mine"));
        let (drive, remote) = (fixture.view.drive.clone(), fixture.remote.clone());
        fixture.remote.during_next_upload(move || {
            assert!(View::new(drive).unlink(ROOT, OsStr::new("new")).is_ok());
            remote.set_offline(true);
        });
        let _ = fixture.view.drive.sync(&|_| {});
        fixture.remote.set_offline(false);
        fixture.remote.write("new", "theirs");
        synced(&fixture);
        assert!(fixture.stat("new").is_ok());
    }

    #[test]
    fn a_change_after_an_offline_restart_is_not_hidden() {
        for changed in [false, true] {
            let mut fixture = fixture(&[("a", "one")]);
            fixture.remote.set_offline(true);
            fixture.restart();
            drop(made(&fixture, "new", "mine"));
            assert_eq!(renamed(&fixture, (ROOT, "new"), (ROOT, "a")), None);
            assert_eq!(remove(&fixture, ROOT, "a"), None);
            fixture.remote.set_offline(false);
            if changed {
                fixture.remote.write("a", "theirs");
            }
            synced(&fixture);
            assert_eq!(fixture.stat("a").is_ok(), changed);
        }
    }

    #[test]
    fn a_server_change_not_downloaded_is_not_hidden() {
        let fixture = fixture(&[("a", "one")]);
        fixture.view.drive.pin("a", &|_| {}).unwrap();
        let inode = fixture.stat("a").unwrap().ino.0;
        let open = fixture.view.open(inode, OFlags::RDONLY).ok().unwrap();
        fixture.remote.write("a", "theirs");
        // Seen, but the open file is not replaced.
        synced(&fixture);
        assert_eq!(remove(&fixture, ROOT, "a"), None);
        drop(open);
        fixture.view.drive.refresh(&|_| {}).unwrap();
        assert!(fixture.stat("a").is_ok());
    }

    #[test]
    fn pin_and_download_show_a_removed_name_again() {
        let fixture = fixture(&[("a.txt", "one"), ("b.txt", "two"), ("c.txt", "three")]);
        let drive = &fixture.view.drive;
        drive.pin("a.txt", &|_| {}).unwrap();
        for name in ["b.txt", "c.txt"] {
            drive.open(name, &|_| {}).unwrap();
        }
        for name in ["a.txt", "b.txt", "c.txt"] {
            fixture.stat(name).unwrap();
            assert_eq!(remove(&fixture, ROOT, name), None);
        }
        assert_eq!(fixture.names(ROOT), [".nomedia"]);
        // Put there without the view, so that the pin downloads nothing.
        fs::write(fixture.content.join("c.txt"), "three").unwrap();
        drive.pin("c.txt", &|_| {}).unwrap();
        // A pinned file is downloaded again.
        synced(&fixture);
        assert_eq!(fixture.names(ROOT), [".nomedia", "a.txt", "c.txt"]);
        drive.pin("b.txt", &|_| {}).unwrap();
        shown_without_content(&fixture, &["a.txt", "b.txt", "c.txt"]);
    }

    /// That no mark is left: the names are listed without their content.
    fn shown_without_content(fixture: &Fixture, names: &[&str]) {
        for name in names {
            fixture.view.drive.free_up_space(name, &|_| {}).unwrap();
            assert_eq!(local(fixture, name), None);
            assert!(fixture.stat(name).is_ok(), "{name}");
        }
    }

    fn remove_folder(fixture: &Fixture, folder: u64, name: &str) -> Option<i32> {
        code(fixture.view.remove_folder(folder, OsStr::new(name)))
    }

    fn folder(fixture: &Fixture, parent: u64, name: &str) -> u64 {
        let made = fixture.view.make_folder(parent, OsStr::new(name), 0o700);
        made.ok().unwrap().ino.0
    }

    #[test]
    fn a_server_folder_is_neither_removed_nor_renamed() {
        let mut fixture = fixture(&[("docs/a.txt", "one"), ("gone", "x")]);
        let refused = Some(Os::PERM.raw_os_error());
        // Listed, whether only online, emptied or made here.
        let docs = fixture.stat("docs").unwrap().ino.0;
        fixture.view.drive.open("docs/a.txt", &|_| {}).unwrap();
        assert_eq!(remove(&fixture, docs, "a.txt"), None);
        assert!(fixture.names(docs).is_empty());
        // Uploaded, and in no listing yet.
        let up = folder(&fixture, ROOT, "up");
        folder(&fixture, up, "sub");
        fs::write(fixture.content.join("up/sub/new"), "new").unwrap();
        synced(&fixture);
        folder(&fixture, ROOT, "mine");
        for restarted in [false, true] {
            if restarted {
                fixture.remote.set_offline(true);
                fixture.restart();
                fixture.stat("up/sub").unwrap();
                fixture.stat("mine").unwrap();
            }
            for (parent, name) in [(ROOT, "docs"), (ROOT, "up"), (ROOT, "up/sub")] {
                let (parent, name) = match name.split_once('/') {
                    Some((_, name)) => (fixture.stat("up").unwrap().ino.0, name),
                    None => (parent, name),
                };
                assert_eq!(remove_folder(&fixture, parent, name), refused, "{name}");
                let result = renamed(&fixture, (parent, name), (ROOT, "x"));
                assert_eq!(result, refused, "{name}");
                let result = renamed(&fixture, (ROOT, "mine"), (parent, name));
                assert_eq!(result, refused, "{name}");
            }
        }
        // The remote may have a file of this name, which is not shown.
        fixture.remote.set_offline(false);
        fixture.view.drive.open("gone", &|_| {}).unwrap();
        assert_eq!(remove(&fixture, ROOT, "gone"), None);
        assert_eq!(renamed(&fixture, (ROOT, "mine"), (ROOT, "gone")), refused);
        assert!(fixture.content.join("mine").is_dir());
    }

    #[test]
    fn a_local_folder_is_removed_and_renamed_with_all_below_it() {
        let mut fixture = fixture(&[]);
        let mine = folder(&fixture, ROOT, "mine");
        let sub = folder(&fixture, mine, "sub");
        fs::write(fixture.content.join("mine/sub/a"), "a").unwrap();
        let file = fixture.stat("mine/sub/a").unwrap().ino.0;
        let other = folder(&fixture, ROOT, "other");
        let not_empty = Some(Os::NOTEMPTY.raw_os_error());
        assert_eq!(remove_folder(&fixture, ROOT, "mine"), not_empty);
        let result = renamed(&fixture, (ROOT, "other"), (ROOT, "mine"));
        assert_eq!(result, not_empty);
        drop(made(&fixture, "plain", "p"));
        let result = renamed(&fixture, (ROOT, "mine"), (ROOT, "plain"));
        assert_eq!(result, Some(Os::NOTDIR.raw_os_error()));
        let keep = RenameFlags::RENAME_NOREPLACE;
        let result = flagged(&fixture, (ROOT, "mine"), (ROOT, "other"), keep);
        assert_eq!(result, Some(Os::EXIST.raw_os_error()));

        // Over an empty folder.
        assert_eq!(renamed(&fixture, (ROOT, "mine"), (ROOT, "other")), None);
        assert!(fixture.view.inode_attributes(other).is_err());
        for restarted in [false, true] {
            if restarted {
                fixture.restart();
            }
            for (path, number) in [("other", mine), ("other/sub", sub), ("other/sub/a", file)] {
                assert_eq!(fixture.stat(path).unwrap().ino.0, number, "{path}");
                assert!(fixture.view.inode_attributes(number).is_ok(), "{path}");
            }
        }
        assert_eq!(fixture.names(ROOT), [".nomedia", "other", "plain"]);
        assert_eq!(remove(&fixture, sub, "a"), None);
        assert_eq!(remove_folder(&fixture, mine, "sub"), None);
        assert_eq!(remove_folder(&fixture, ROOT, "other"), None);
        assert!(fixture.view.inode_attributes(mine).is_err());
        assert_eq!(fixture.names(ROOT), [".nomedia", "plain"]);
    }

    #[test]
    fn a_folder_rename_pushes_nothing_past_the_depth_limit() {
        // What is in `mine`, and the deepest folder it fits below.
        for (below, is_file, deepest) in [
            ("a", true, MAX_DEPTH - 2),
            ("sub", false, MAX_DEPTH - 3),
            ("sub/a", true, MAX_DEPTH - 3),
        ] {
            let fixture = fixture(&[]);
            let below = format!("mine/{below}");
            let at = fixture.content.join(&below);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            if is_file {
                fs::write(&at, "content").unwrap();
            } else {
                fs::create_dir(&at).unwrap();
            }
            let mut parent = ROOT;
            let mut names = Vec::new();
            for depth in 1..=deepest + 1 {
                parent = folder(&fixture, parent, "d");
                names.push("d");
                if depth < deepest {
                    continue;
                }
                let moved = below.replacen("mine", &format!("{}/mine", names.join("/")), 1);
                let result = renamed(&fixture, (ROOT, "mine"), (parent, "mine"));
                if depth == deepest {
                    assert_eq!(result, None, "{below}");
                    assert!(fixture.stat(&moved).is_ok(), "{below}");
                    let back = renamed(&fixture, (parent, "mine"), (ROOT, "mine"));
                    assert_eq!(back, None, "{below}");
                } else {
                    assert_eq!(result, Some(Os::INVAL.raw_os_error()), "{below}");
                    assert!(fixture.stat(&below).is_ok(), "{below}");
                    assert!(!fixture.content.join(&moved).exists(), "{below}");
                }
            }
        }
    }

    #[test]
    fn an_open_file_stays_protected_below_a_renamed_folder() {
        let fixture = fixture(&[]);
        let mine = folder(&fixture, ROOT, "mine");
        fs::write(fixture.content.join("mine/a"), "a").unwrap();
        let inode = fixture.stat("mine/a").unwrap().ino.0;
        let open = fixture.view.open(inode, OFlags::RDONLY).ok().unwrap();
        let open = open.ok().unwrap();
        assert_eq!(renamed(&fixture, (ROOT, "mine"), (ROOT, "moved")), None);
        let tree = fixture.view.drive.tree();
        let path = |name| RelPath::new(name).unwrap();
        assert!(tree.is_open(&path("moved/a")));
        assert!(!tree.is_open(&path("mine/a")));
        assert_eq!(fixture.view.path(mine).ok().unwrap(), Some(path("moved")));
        synced(&fixture);
        fixture.remote.write("moved/a", "theirs");
        synced(&fixture);
        assert_eq!(local(&fixture, "moved/a").as_deref(), Some("a"));
        drop(open);
        synced(&fixture);
        assert_eq!(local(&fixture, "moved/a").as_deref(), Some("theirs"));
    }

    #[test]
    fn a_folder_renamed_or_emptied_during_an_upload_loses_nothing() {
        for rename in [true, false] {
            let fixture = fixture(&[]);
            let mine = folder(&fixture, ROOT, "mine");
            fs::write(fixture.content.join("mine/a"), "content").unwrap();
            let drive = fixture.view.drive.clone();
            fixture.remote.during_next_upload(move || {
                let view = View::new(drive);
                let name = OsStr::new("mine");
                if rename {
                    let to = (ROOT, OsStr::new("moved"));
                    let done = view.rename((ROOT, name), to, RenameFlags::empty());
                    assert!(done.is_ok());
                } else {
                    let inode = view.attributes(&RelPath::new("mine").unwrap());
                    let inode = inode.ok().unwrap().ino.0;
                    assert!(view.unlink(inode, OsStr::new("a")).is_ok());
                    // The remote gets the file, so the folder stays.
                    let refused = code(view.remove_folder(ROOT, name));
                    assert_eq!(refused, Some(Os::PERM.raw_os_error()));
                }
            });
            synced(&fixture);
            synced(&fixture);
            assert_eq!(fixture.remote.read("mine/a").as_deref(), Some("content"));
            assert_eq!(fixture.stat("mine/a"), Err(Os::NOENT.raw_os_error()));
            if rename {
                assert_eq!(local(&fixture, "moved/a").as_deref(), Some("content"));
                let moved = fixture.remote.read("moved/a");
                assert_eq!(moved.as_deref(), Some("content"));
            } else {
                assert!(fixture.view.inode_attributes(mine).is_ok());
            }
        }
    }

    #[test]
    fn only_local_files_are_removed_or_renamed() {
        let fixture = fixture(&[("a.txt", "one"), ("docs/b.txt", "two")]);
        fs::create_dir(fixture.content.join("mine")).unwrap();
        fs::write(fixture.content.join("local"), "mine").unwrap();
        let docs = fixture.stat("docs").unwrap().ino.0;
        let refused = Some(Os::PERM.raw_os_error());
        for (folder, name) in [(ROOT, "a.txt"), (docs, "b.txt"), (ROOT, ".nomedia")] {
            assert_eq!(remove(&fixture, folder, name), refused, "{name}");
            assert_eq!(renamed(&fixture, (folder, name), (ROOT, "x")), refused);
        }
        // Only the server has `docs`.
        assert_eq!(
            code(fixture.view.remove_folder(ROOT, OsStr::new("docs"))),
            refused
        );
        assert_eq!(renamed(&fixture, (ROOT, "docs"), (ROOT, "x")), refused);
        for (name, error) in [
            (".Trash", Os::PERM),
            (".nomedia", Os::PERM),
            ("docs", Os::ISDIR),
            ("mine", Os::ISDIR),
            (".tuna-clouddrive-1-2.tmp", Os::INVAL),
        ] {
            let result = renamed(&fixture, (ROOT, "local"), (ROOT, name));
            assert_eq!(result, Some(error.raw_os_error()), "{name}");
        }
        let exists = Some(Os::EXIST.raw_os_error());
        let keep = RenameFlags::RENAME_NOREPLACE;
        // Also an online-only file keeps its name.
        let result = flagged(&fixture, (ROOT, "local"), (ROOT, "a.txt"), keep);
        assert_eq!(result, exists);
        let exchange = RenameFlags::RENAME_EXCHANGE;
        let result = flagged(&fixture, (ROOT, "local"), (ROOT, "a.txt"), exchange);
        assert_eq!(result, Some(Os::INVAL.raw_os_error()));
        assert_eq!(local(&fixture, "local").as_deref(), Some("mine"));
        assert_eq!(fixture.remote.fetches(), 0);
        // Only the server has `docs`: it is made here first.
        let result = flagged(&fixture, (ROOT, "local"), (docs, "new"), keep);
        assert_eq!(result, None);
        assert_eq!(local(&fixture, "docs/new").as_deref(), Some("mine"));
    }

    #[test]
    fn the_number_follows_a_rename_and_survives_a_restart() {
        let mut fixture = fixture(&[("a.txt", "one"), ("b.txt", "two")]);
        fixture.view.drive.open("a.txt", &|_| {}).unwrap();
        let number = fixture.stat("a.txt").unwrap().ino.0;
        let replaced = fixture.stat("b.txt").unwrap().ino.0;
        assert_eq!(renamed(&fixture, (ROOT, "a.txt"), (ROOT, "b.txt")), None);
        assert_eq!(fixture.stat("b.txt").unwrap().ino.0, number);
        assert!(fixture.view.inode_attributes(number).is_ok());
        assert!(fixture.view.inode_attributes(replaced).is_err());
        assert_eq!(fixture.names(ROOT), [".nomedia", "b.txt"]);
        fixture.view.drive.refresh(&|_| {}).unwrap();
        // The catalogue's file is still one that can be trusted.
        fixture.remote.set_offline(true);
        fixture.restart();
        assert_eq!(fixture.names(ROOT), [".nomedia", "b.txt"]);
        assert_eq!(fixture.stat("b.txt").unwrap().ino.0, number);
    }

    #[test]
    fn a_save_by_renaming_a_temporary_file_is_uploaded() {
        let fixture = fixture(&[("a.txt", "one")]);
        fixture.view.drive.pin("a.txt", &|_| {}).unwrap();
        for name in [".goutputstream-ABC123", ".xdp-a.txt-ABC123"] {
            let file = made(&fixture, name, name);
            // Never uploaded under this name.
            synced(&fixture);
            assert_eq!(fixture.remote.paths(), ["a.txt"]);
            assert_eq!(renamed(&fixture, (ROOT, name), (ROOT, "a.txt")), None);
            drop(file);
            synced(&fixture);
            assert_eq!(fixture.remote.read("a.txt").as_deref(), Some(name));
            assert_eq!(fixture.names(ROOT), [".nomedia", "a.txt"]);
        }
        let file = made(&fixture, ".goutputstream-gone", "x");
        assert_eq!(remove(&fixture, ROOT, ".goutputstream-gone"), None);
        drop(file);
    }

    #[test]
    fn mount_replace_of_an_online_only_file_keeps_both() {
        let fixture = fixture(&[("a.txt", "theirs")]);
        drop(made(&fixture, "new", "mine"));
        assert_eq!(renamed(&fixture, (ROOT, "new"), (ROOT, "a.txt")), None);
        assert_eq!(fixture.remote.fetches(), 0);
        assert_eq!(local(&fixture, "a.txt").as_deref(), Some("mine"));
        synced(&fixture);
        synced(&fixture);
        assert_eq!(local(&fixture, "a.txt").as_deref(), Some("theirs"));
        let copy = fixture.remote.read("a (conflicted copy).txt");
        assert_eq!(copy.as_deref(), Some("mine"));
    }

    #[test]
    fn a_new_file_at_a_freed_name_takes_its_base() {
        let fixture = fixture(&[("a.txt", "one"), ("b.txt", "two")]);
        for name in ["a.txt", "b.txt"] {
            fixture.view.drive.open(name, &|_| {}).unwrap();
        }
        assert_eq!(remove(&fixture, ROOT, "a.txt"), None);
        assert_eq!(renamed(&fixture, (ROOT, "b.txt"), (ROOT, "b~")), None);
        drop(made(&fixture, "a.txt", "new a"));
        drop(made(&fixture, "b.txt", "new b"));
        synced(&fixture);
        assert_eq!(fixture.remote.paths(), ["a.txt", "b.txt", "b~"]);
        assert_eq!(fixture.remote.read("a.txt").as_deref(), Some("new a"));
        assert_eq!(fixture.remote.read("b.txt").as_deref(), Some("new b"));
        shown_without_content(&fixture, &["a.txt", "b.txt"]);
    }

    #[test]
    fn a_file_renamed_onto_a_freed_name_shows_it_again() {
        let fixture = fixture(&[("a.txt", "one")]);
        fixture.view.drive.open("a.txt", &|_| {}).unwrap();
        assert_eq!(remove(&fixture, ROOT, "a.txt"), None);
        drop(made(&fixture, "new", "mine"));
        assert_eq!(renamed(&fixture, (ROOT, "new"), (ROOT, "a.txt")), None);
        synced(&fixture);
        shown_without_content(&fixture, &["a.txt"]);
    }

    #[test]
    fn an_open_file_stays_protected_under_its_new_name() {
        let fixture = fixture(&[("a.txt", "one"), ("b.txt", "two")]);
        let drive = &fixture.view.drive;
        drive.pin("a.txt", &|_| {}).unwrap();
        drive.pin("b.txt", &|_| {}).unwrap();
        let inode = fixture.stat("a.txt").unwrap().ino.0;
        let open = fixture.view.open(inode, OFlags::RDONLY).ok().unwrap();
        let open = open.ok().unwrap();
        assert_eq!(renamed(&fixture, (ROOT, "a.txt"), (ROOT, "b.txt")), None);
        fixture.remote.write("b.txt", "theirs");
        synced(&fixture);
        // `a.txt` is downloaded again; the open file is not replaced.
        assert_eq!(local(&fixture, "a.txt").as_deref(), Some("one"));
        assert_eq!(local(&fixture, "b.txt").as_deref(), Some("one"));
        let path = |name| RelPath::new(name).unwrap();
        assert!(drive.tree().is_open(&path("b.txt")));
        assert!(!drive.tree().is_open(&path("a.txt")));
        assert!(matches!(
            drive.free_up_space("b.txt", &|_| {}),
            Err(DriveError::Open)
        ));
        drop(open);
        synced(&fixture);
        assert_eq!(local(&fixture, "b.txt").as_deref(), Some("theirs"));
    }

    #[test]
    fn a_removed_stand_in_comes_back() {
        let fixture = fixture(&[("page", "")]);
        fixture.remote.set_web_only("page");
        fixture.view.drive.sync(&|_| {}).unwrap();
        assert_eq!(remove(&fixture, ROOT, "page.tuna-web"), None);
        assert_eq!(fixture.names(ROOT), [".nomedia"]);
        fixture.view.drive.sync(&|_| {}).unwrap();
        assert_eq!(fixture.names(ROOT), [".nomedia", "page.tuna-web"]);
    }

    #[test]
    fn the_nomedia_file_of_the_mount_cannot_be_written() {
        let fixture = fixture(&[]);
        let inode = fixture.stat(".nomedia").unwrap().ino.0;
        let refused = Some(Os::PERM.raw_os_error());
        assert_eq!(code(fixture.view.open(inode, OFlags::WRONLY)), refused);
        assert_eq!(code(fixture.view.change(inode, &sized(0), None)), refused);
    }

    #[test]
    fn sync_leaves_an_open_file_alone() {
        let fixture = fixture(&[("a.txt", "one"), ("b.txt", "two"), ("c.txt", "three")]);
        let drive = &fixture.view.drive;
        let read = |name: &str| fs::read_to_string(fixture.content.join(name)).unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            drive.pin(name, &|_| {}).unwrap();
        }
        let open = |name| {
            let inode = fixture.stat(name).unwrap().ino.0;
            fixture
                .view
                .open(inode, OFlags::RDONLY)
                .ok()
                .unwrap()
                .ok()
                .unwrap()
        };
        // Two handles of one file, and one of each other.
        let first = open("a.txt");
        let second = open("a.txt");
        let others = (open("b.txt"), open("c.txt"));
        fixture.remote.write("a.txt", "new");
        fixture.remote.remove("b.txt");
        // Changed on both sides: a conflict copy would replace it.
        fs::write(fixture.content.join("c.txt"), "mine").unwrap();
        fixture.remote.write("c.txt", "theirs");
        drop(first);

        for _ in 0..2 {
            let report = drive.sync(&|_| {}).unwrap();
            assert!(report.failed.is_empty(), "{:?}", report.failed);
        }
        assert_eq!(read("a.txt"), "one");
        assert_eq!(read("b.txt"), "two");
        assert_eq!(read("c.txt"), "mine");
        assert_eq!(fs::read_dir(&fixture.content).unwrap().count(), 3);
        assert_eq!(drive.state("a.txt").unwrap(), ItemState::Syncing);
        assert!(drive.free_up_space("a.txt", &|_| {}).is_err());
        let refused = drive.free_up_space("b.txt", &|_| {});
        assert!(matches!(refused, Err(DriveError::Open)), "{refused:?}");
        assert_eq!(read("a.txt"), "one");
        // Pinning it again is not an error either.
        drive.pin("a.txt", &|_| {}).unwrap();
        assert_eq!(read("a.txt"), "one");

        drop((second, others));
        assert!(drive.sync(&|_| {}).unwrap().failed.is_empty());
        assert_eq!(read("a.txt"), "new");
        assert!(!fixture.content.join("b.txt").exists());
        assert_eq!(read("c.txt"), "theirs");
        assert_eq!(read("c (conflicted copy).txt"), "mine");
        assert_eq!(drive.state("a.txt").unwrap(), ItemState::Synced);
        drive.free_up_space("a.txt", &|_| {}).unwrap();
        assert!(!fixture.content.join("a.txt").exists());

        // An open that downloads first holds the file too, and one outside
        // the mount does not.
        let path = RelPath::new("a.txt").unwrap();
        let opened = drive.open_held(&path, &|_| {}, &|| true).unwrap();
        assert!(drive.free_up_space("a.txt", &|_| {}).is_err());
        drop(opened);
        let _outside = drive.open("a.txt", &|_| {}).unwrap();
        drive.free_up_space("a.txt", &|_| {}).unwrap();
        // One that fails holds nothing.
        fixture.remote.set_offline(true);
        assert!(drive.open_held(&path, &|_| {}, &|| true).is_err());
        assert!(!drive.tree().is_open(&path));
    }

    #[test]
    fn a_mount_needs_an_empty_root_apart_from_the_content() {
        let dir = tempfile::tempdir().unwrap();
        let remote = MockRemote::with(&[]);
        let refused = |drive: io::Result<Drive>| {
            let error = mount(Arc::new(drive.unwrap())).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        };
        let (public, content) = (dir.path().join("public"), dir.path().join("public/in"));
        fs::create_dir_all(&content).unwrap();
        refused(Drive::new(&public, remote.clone()));
        let store = dir.path().join("store.json");
        refused(Drive::with_content_folder(
            &public,
            &content,
            remote.clone(),
            &store,
            "mock",
        ));
        let apart = dir.path().join("content");
        fs::create_dir(&apart).unwrap();
        // `public` still holds `in`.
        refused(Drive::with_content_folder(
            &public, &apart, remote, &store, "mock",
        ));
    }

    #[test]
    fn the_listing_and_the_numbers_are_kept_across_a_restart() {
        let mut fixture = fixture(&[("a.txt", "one"), ("docs/b.txt", "two"), ("gone", "x")]);
        fs::create_dir(fixture.content.join("mine")).unwrap();
        fs::write(fixture.content.join("mine/new"), "local").unwrap();
        std::os::unix::fs::symlink("a.txt", fixture.content.join("link")).unwrap();
        fixture.view.drive.open("gone", &|_| {}).unwrap();
        let paths = [
            "a.txt",
            "docs",
            "docs/b.txt",
            "gone",
            "link",
            "mine",
            "mine/new",
        ];
        let numbers = |fixture: &Fixture| paths.map(|path| fixture.stat(path).unwrap().ino.0);
        let before = numbers(&fixture);
        // Downloaded, then no longer listed.
        fixture.remote.remove("gone");
        fixture.view.drive.refresh(&|_| {}).unwrap();

        fixture.remote.set_offline(true);
        fixture.restart();
        assert_eq!(
            fixture.names(ROOT),
            [".nomedia", "a.txt", "docs", "gone", "link", "mine"]
        );
        assert_eq!(numbers(&fixture), before);
        assert_eq!(fixture.stat("docs/b.txt").unwrap().size, 3);

        fixture.remote.set_offline(false);
        fixture.restart();
        fixture.view.drive.refresh(&|_| {}).unwrap();
        assert_eq!(numbers(&fixture), before);
        fixture.remote.write("later", "new");
        fixture.view.drive.refresh(&|_| {}).unwrap();
        assert!(!before.contains(&fixture.stat("later").unwrap().ino.0));
    }

    #[test]
    fn a_number_is_kept_while_the_listing_takes_over_from_a_local_file() {
        let mut fixture = fixture(&[]);
        fs::write(fixture.content.join("new"), "local").unwrap();
        let number = fixture.stat("new").unwrap().ino.0;
        fixture.remote.write("new", "local");
        fixture.view.drive.refresh(&|_| {}).unwrap();
        assert_eq!(fixture.stat("new").unwrap().ino.0, number);
        // As Free up space does.
        fs::remove_file(fixture.content.join("new")).unwrap();
        assert_eq!(fixture.stat("new").unwrap().ino.0, number);
        fixture.view.drive.refresh(&|_| {}).unwrap();
        fixture.restart();
        assert_eq!(fixture.stat("new").unwrap().ino.0, number);
    }

    #[test]
    fn a_local_item_keeps_its_number_when_the_server_has_another_kind() {
        // A downloaded file that is now a folder, and the other way round.
        for (before, after) in [("x", "x/y"), ("x/y", "x")] {
            let mut fixture = fixture(&[(before, "one")]);
            fixture.view.drive.open(before, &|_| {}).unwrap();
            let paths = if before == "x" {
                vec!["x"]
            } else {
                vec!["x", "x/y"]
            };
            let numbers = |fixture: &Fixture| {
                let numbers = paths.iter().map(|path| fixture.stat(path).unwrap().ino.0);
                numbers.collect::<Vec<_>>()
            };
            let numbered = numbers(&fixture);
            fixture.remote.remove(before);
            fixture.remote.write(after, "two");
            for _ in 0..2 {
                fixture.view.drive.refresh(&|_| {}).unwrap();
            }
            // Nothing has looked since, so the file must hold them.
            fixture.restart();
            assert_eq!(numbers(&fixture), numbered, "{before}");
        }
    }
}
