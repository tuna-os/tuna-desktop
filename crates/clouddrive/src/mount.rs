//! A read-only FUSE file system at a drive's public root (ADR 0020, sub-slice
//! 3a-2a). The service mounts new drive folders with it under
//! `--placeholders` (3a-2b).
//!
//! A folder shows the entries of the content folder and, where that has none
//! of the name, those of the catalogue. Looking and listing never ask the
//! engine anything. Opening a file that is online-only downloads it first,
//! within what the [`Guard`] allows. The root has an empty `.nomedia` file
//! that is nowhere else, unless the drive has a file of that name.
//!
//! Nothing here logs: names and errors may be private.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use fuser::{
    BackgroundSession, Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags,
    Generation, INodeNo, LockOwner, MountOption, OpenAccMode, OpenFlags, ReplyAttr, ReplyData,
    ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, Request,
};
use rustix::fs::Stat;

use crate::catalogue::{new_inode, CatalogueEntry, CatalogueKind, NumberKind, Numbered};
use crate::drive::{Drive, DriveError};
use crate::engine::EngineError;
use crate::guard::Guard;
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

/// A mounted drive. Dropping it unmounts, lazily if a file is still open: a
/// download under way is left to finish.
pub struct Mounted {
    stopped: Arc<AtomicBool>,
    _session: BackgroundSession,
}

impl Drop for Mounted {
    fn drop(&mut self) {
        // The opens still waiting for a download are not to start one.
        self.stopped.store(true, Ordering::Relaxed);
    }
}

/// Mounts `drive` read-only at its [root](Drive::root), which must be empty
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
    let (downloads, queue) = mpsc::channel::<(RelPath, ReplyOpen)>();
    let view = View::new(drive.clone());
    let handles = Arc::new(Handles::default());
    let filesystem = DriveFs {
        view,
        handles: handles.clone(),
        downloads,
        guard: guard.clone(),
    };
    let mut config = Config::default();
    config.mount_options = vec![
        MountOption::RO,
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
            for (path, reply) in queue {
                if stop.load(Ordering::Relaxed) {
                    reply.error(Errno::ENOTCONN);
                    continue;
                }
                let listed = drive.listed(&path).and_then(|entry| entry.size);
                let admit = || guard.admit(listed.unwrap_or(0));
                match drive.open_held(&path, &|_| {}, &admit) {
                    Ok((file, held)) => {
                        reply.opened(handles.file(file, Some(held)), FopenFlags::empty())
                    }
                    Err(error) => reply.error(errno(&error)),
                }
            }
        })?;
    Ok(Mounted {
        stopped,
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
            Item::Local(stat) => (
                u64::try_from(stat.st_size).unwrap_or(0),
                time(stat.st_mtime, stat.st_mtime_nsec as u32),
                (stat.st_mode & 0o777) as u16,
            ),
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
                let content = self.drive.content_folder().symlink_metadata();
                let content = content.map_err(|error| io_errno(&error))?;
                let modified = time(content.mtime(), content.mtime_nsec() as u32);
                let perm = (content.mode() & 0o777) as u16;
                Ok(attr(ROOT, FileType::Directory, 0, modified, perm))
            }
        }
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

    /// The content file at `inode`, or the path to download it from.
    fn open(&self, inode: u64) -> Result<Result<Opened, RelPath>, Errno> {
        let path = self.path(inode)?.ok_or(Errno::EISDIR)?;
        // Before looking, so that the file is not replaced or removed between
        // that and the reads. Dropped again if nothing local is opened.
        let held = self.drive.tree().hold_open(&path);
        match self.item(&path)? {
            Item::Local(_) => match self.drive.tree().read(&path) {
                Ok(Some(file)) => Ok(Ok((file, Some(held)))),
                Ok(None) => Err(Errno::ENOENT),
                Err(error) => Err(io_errno(&error)),
            },
            Item::Listed(entry) if entry.kind == CatalogueKind::File => Ok(Err(path)),
            Item::Listed(_) => Err(Errno::EISDIR),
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
    files: Mutex<HashMap<u64, Arc<Opened>>>,
    folders: Mutex<HashMap<u64, Entries>>,
}

impl Handles {
    fn next(&self) -> u64 {
        self.last.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Kept until the file is released, or the mount is gone.
    fn file(&self, file: File, held: Option<Held>) -> FileHandle {
        let handle = self.next();
        lock(&self.files).insert(handle, Arc::new((file, held)));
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

/// Mounted read-only, so the kernel refuses every change with `EROFS` before
/// it gets here.
struct DriveFs {
    view: View,
    handles: Arc<Handles>,
    downloads: mpsc::Sender<(RelPath, ReplyOpen)>,
    guard: Arc<Guard>,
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
        match self.view.inode_attributes(ino.0) {
            Ok(attributes) => reply.attr(&TTL, &attributes),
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
        if flags.acc_mode() != OpenAccMode::O_RDONLY {
            return reply.error(Errno::EROFS);
        }
        match self.view.open(ino.0) {
            Ok(Ok((file, held))) => {
                reply.opened(self.handles.file(file, held), FopenFlags::empty())
            }
            // Asked here, while the process waits for the answer.
            Ok(Err(_)) if self.guard.refuses(req.pid()) => reply.error(Errno::EPERM),
            // The worker ends only after this is dropped, and a reply that is
            // dropped unsent answers with an error.
            Ok(Err(path)) => drop(self.downloads.send((path, reply))),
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
        let file = lock(&self.handles.files).get(&fh.0).cloned();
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
    use std::path::PathBuf;

    use rustix::io::Errno as Os;

    use super::*;
    use crate::drive::ItemState;
    use crate::support::MockRemote;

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
        let opened = fixture.view.open(shown.ino.0).ok().unwrap();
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
        let path = fixture.view.open(inode).map(Result::unwrap_err);
        assert_eq!(path.map(|p| p.as_str().to_owned()).ok().unwrap(), "a.txt");

        fixture.remote.set_offline(true);
        let error = fixture.view.drive.open("a.txt", &|_| {}).unwrap_err();
        assert_eq!(errno(&error).code(), Os::NETUNREACH.raw_os_error());
        assert_eq!(fs::read_dir(&fixture.content).unwrap().count(), 0);

        fs::write(fixture.content.join("a.txt"), "here").unwrap();
        let mut content = String::new();
        let mut file = fixture.view.open(inode).ok().unwrap().unwrap().0;
        file.read_to_string(&mut content).unwrap();
        assert_eq!(content, "here");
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
            fixture.view.open(inode).ok().unwrap().ok().unwrap()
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
