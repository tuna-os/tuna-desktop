//! File access below a drive's root that never follows a symlink and never
//! overwrites content it has not looked at.

use std::collections::HashMap;
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rustix::fs::{
    chmod, chownat, fchmod, fstat, fstatvfs, fsync, linkat, mkdirat, open, openat, readlinkat,
    renameat_with, statat, symlinkat, unlinkat, utimensat, AtFlags, Dir, FileType, Gid, Mode,
    OFlags, RenameFlags, Stat, StatVfs, Timestamps, Uid,
};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

pub type Digest = [u8; 32];

/// The longest file name Linux file systems take, in bytes.
const NAME_MAX: usize = 255;
/// How deep a folder tree is followed, on either side: the most components a
/// path found in one has.
pub const MAX_DEPTH: usize = 128;

const TEMPORARY_PREFIX: &str = ".tuna-clouddrive-";
const TEMPORARY_SUFFIX: &str = ".tmp";

/// What the name of a stand-in ends with: a small file beside the path of a
/// web-only item, which opens its page.
const STAND_IN_SUFFIX: &str = ".tuna-web";
/// All a stand-in holds: no address, account or token.
const STAND_IN: &[u8] = b"Tuna Cloud Drives: this item opens in a web browser.\n";

/// The digest of what a stand-in holds.
pub fn stand_in_digest() -> Digest {
    Sha256::digest(STAND_IN).into()
}

/// A checked path below the root: no empty, `.` or `..` component, no NUL,
/// not absolute.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct RelPath(String);

impl TryFrom<String> for RelPath {
    type Error = &'static str;

    fn try_from(path: String) -> Result<Self, Self::Error> {
        Self::new(&path).ok_or("not a path in a cloud drive")
    }
}

impl RelPath {
    pub fn new(path: &str) -> Option<Self> {
        path.split('/')
            .all(valid_name)
            .then(|| Self(path.to_owned()))
    }

    /// The entry `name` of `folder` (`None` for the root).
    pub fn child(folder: Option<&Self>, name: &str) -> Option<Self> {
        if name.contains('/') || !valid_name(name) {
            return None;
        }
        Some(match folder {
            Some(folder) => Self(format!("{}/{name}", folder.0)),
            None => Self(name.to_owned()),
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Where this path is once `from` is renamed to `to`: `None` if it is
    /// neither `from` nor below it.
    pub(crate) fn moved(&self, from: &Self, to: &Self) -> Option<Self> {
        let rest = self.0.strip_prefix(&from.0)?;
        (rest.is_empty() || rest.starts_with('/')).then(|| Self(format!("{}{rest}", to.0)))
    }

    /// The folders the path is in, outermost first.
    pub fn parents(&self) -> impl Iterator<Item = Self> + '_ {
        let ends = self.0.match_indices('/').map(|(end, _)| end);
        ends.map(|end| Self(self.0[..end].to_owned()))
    }

    /// Where the stand-in of the item at this path goes, unless the name
    /// would be too long.
    pub fn stand_in(&self) -> Option<Self> {
        let fits = self.split().1.len() + STAND_IN_SUFFIX.len() <= NAME_MAX;
        fits.then(|| Self(format!("{}{STAND_IN_SUFFIX}", self.0)))
    }

    /// The path of the item a stand-in at this path is for, if it has the
    /// name of one.
    pub fn stood_for(&self) -> Option<Self> {
        Self::new(self.0.strip_suffix(STAND_IN_SUFFIX)?)
    }

    /// Whether the name is that of a stand-in. Its content decides the rest.
    pub fn has_stand_in_name(&self) -> bool {
        self.0.ends_with(STAND_IN_SUFFIX)
    }

    fn split(&self) -> (Option<&str>, &str) {
        match self.0.rsplit_once('/') {
            Some((folder, name)) => (Some(folder), name),
            None => (None, &self.0),
        }
    }

    /// The same folder, another file name.
    fn sibling(&self, name: &str) -> Self {
        Self(match self.split().0 {
            Some(folder) => format!("{folder}/{name}"),
            None => name.to_owned(),
        })
    }
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

/// `name (conflicted copy).ext`, then `name (conflicted copy 2).ext` and so
/// on, with the name shortened when the whole would be too long.
fn conflict_name(name: &str, number: u32) -> String {
    let suffix = match number {
        1 => " (conflicted copy)".to_owned(),
        n => format!(" (conflicted copy {n})"),
    };
    // A dot at the start hides a file; one far from the end is no extension.
    let dot = name.rfind('.').filter(|dot| *dot > 0);
    let (stem, extension) = match dot {
        Some(dot) if name.len() - dot <= 64 => name.split_at(dot),
        _ => (name, ""),
    };
    let mut end = stem.len().min(NAME_MAX - suffix.len() - extension.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}{extension}", &stem[..end])
}

/// Hashes what passes through it.
pub struct Hashing<T> {
    inner: T,
    hasher: Sha256,
}

impl<T> Hashing<T> {
    pub fn new(inner: T) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
        }
    }

    pub fn digest(self) -> Digest {
        self.hasher.finalize().into()
    }
}

impl<T: Read> Read for Hashing<T> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.hasher.update(&buffer[..count]);
        Ok(count)
    }
}

impl<T: Write> Write for Hashing<T> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(buffer)?;
        self.hasher.update(&buffer[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Reads exactly `left` more bytes: the rest of a longer source is left alone,
/// and a shorter one fails.
pub struct Exactly<T> {
    inner: T,
    left: u64,
}

impl<T> Exactly<T> {
    pub fn new(inner: T, size: u64) -> Self {
        Self { inner, left: size }
    }

    pub fn left(&self) -> u64 {
        self.left
    }
}

impl<T: Read> Read for Exactly<T> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let most = usize::try_from(self.left).map_or(buffer.len(), |left| left.min(buffer.len()));
        if most == 0 {
            return Ok(0);
        }
        let count = self.inner.read(&mut buffer[..most])?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= count as u64;
        Ok(count)
    }
}

/// A finished or partial download beside its target; removed when dropped
/// unless it was installed.
pub struct Temporary {
    folder: OwnedFd,
    name: String,
    pub file: File,
    armed: bool,
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if self.armed {
            let _ = unlinkat(&self.folder, self.name.as_str(), AtFlags::empty());
        }
    }
}

/// What [`Tree::remove`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Removal {
    /// Nothing is left at the path.
    Removed,
    /// The path holds a file with other content.
    Kept,
    /// The same, and a second version is now at this conflict copy.
    KeptBoth(RelPath),
    /// The file is [held open](Tree::hold_open) and was not touched.
    Open,
}

/// What [`Tree::install`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Installed {
    /// The download is at the path.
    Done,
    /// The same, and what was there is now at this conflict copy.
    KeptBoth(RelPath),
    /// The file there is [held open](Tree::hold_open) and was not touched;
    /// the download is gone.
    Open,
}

/// The device and inode of a file, the same under each of its names.
type FileId = (u64, u64);
/// The path of each [`Held`] and the file there, if one was, by its number.
type OpenFiles = Arc<Mutex<HashMap<u64, (RelPath, Option<FileId>)>>>;

/// Keeps a path from being replaced or removed until dropped, and with it
/// every other name of the file there. It follows a
/// [rename](Tree::rename) of it or of a folder it is in.
#[derive(Debug)]
pub struct Held {
    open: OpenFiles,
    number: u64,
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.remove(&self.number);
    }
}

/// What [`Tree::scan`] found.
#[derive(Default)]
pub struct Scan {
    /// Regular files, in no particular order.
    pub files: Vec<RelPath>,
    /// Entries that could not be used, relative to the root and as on disk.
    /// The root itself is the empty path.
    pub problems: Vec<(PathBuf, io::Error)>,
}

/// Entries a scan leaves out without a word:
///
/// - anything but files and folders: symlinks, devices, pipes and sockets;
/// - our own temporary files, `.tuna-clouddrive-*.tmp`;
/// - GLib's temporary files, `.goutputstream-*`, which an app is still
///   writing;
/// - the document portal's, `.xdp-*` files, likewise.
///
/// Other hidden files are ordinary files.
pub(crate) fn left_out(name: &[u8], kind: FileType) -> bool {
    !matches!(kind, FileType::RegularFile | FileType::Directory)
        || is_temporary(name)
        || name.starts_with(b".goutputstream-")
        || (kind == FileType::RegularFile && name.starts_with(b".xdp-"))
}

/// Whether the name is that of one of our temporary files.
pub(crate) fn is_temporary(name: &[u8]) -> bool {
    name.starts_with(TEMPORARY_PREFIX.as_bytes()) && name.ends_with(TEMPORARY_SUFFIX.as_bytes())
}

/// Whether an entry seen a moment ago is gone, or no longer a folder.
fn vanished(error: &io::Error) -> bool {
    use io::ErrorKind::{NotADirectory, NotFound};
    matches!(error.kind(), NotFound | NotADirectory)
}

pub struct Tree {
    root: OwnedFd,
    /// The file system of the root.
    device: u64,
    open: OpenFiles,
}

impl Tree {
    pub fn open(root: &Path) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let root = open(root, flags, Mode::empty())?;
        let device = fstat(&root)?.st_dev;
        Ok(Self {
            root,
            device,
            open: OpenFiles::default(),
        })
    }

    /// Holds `path` open: [`install`](Self::install) and
    /// [`remove`](Self::remove) leave a file there alone. Register before
    /// opening the file: a replacement or removal under way is waited for,
    /// and none starts afterwards.
    pub fn hold_open(&self, path: &RelPath) -> Held {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.insert(number, (path.clone(), self.file_id(path)));
        Held {
            open: self.open.clone(),
            number,
        }
    }

    pub fn is_open(&self, path: &RelPath) -> bool {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        self.held_in(&open, path)
    }

    fn file_id(&self, path: &RelPath) -> Option<FileId> {
        let stat = self.stat(path).ok().flatten()?;
        Some((stat.st_dev, stat.st_ino))
    }

    /// Whether `path`, or the file that is there by another name, is held.
    fn held_in(&self, open: &HashMap<u64, (RelPath, Option<FileId>)>, path: &RelPath) -> bool {
        if open.is_empty() {
            return false;
        }
        let id = self.file_id(path);
        open.values()
            .any(|(held, file)| held == path || (id.is_some() && *file == id))
    }

    /// Runs `step`, one rename, unless `path` is held open. None is added
    /// until it is done.
    fn unless_open<R>(&self, path: &RelPath, step: impl FnOnce() -> R) -> Option<R> {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        (!self.held_in(&open, path)).then(step)
    }

    /// A new symlink at `path` to `target`, which may be anything. Fails if
    /// something is there. Its folder must be there.
    pub(crate) fn symlink(&self, path: &RelPath, target: &Path) -> io::Result<()> {
        let folder = self.folder(path, false)?;
        Ok(symlinkat(target, &folder, path.split().1)?)
    }

    /// Another name, `to`, for the file or symlink at `from`, not for where a
    /// symlink points. Fails if something is at `to`, whose folder must be
    /// there.
    pub(crate) fn hard_link(&self, from: &RelPath, to: &RelPath) -> io::Result<()> {
        let (old, new) = (self.folder(from, false)?, self.folder(to, false)?);
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        linkat(&old, from.split().1, &new, to.split().1, AtFlags::empty())?;
        // What was held before its file was made now has one to go by.
        let id = self.file_id(to);
        for (held, file) in open.values_mut() {
            if held == from && file.is_none() {
                *file = id;
            }
        }
        Ok(())
    }

    /// Removes a file or symlink, not a folder.
    pub(crate) fn remove_file(&self, path: &RelPath) -> io::Result<()> {
        let folder = self.folder(path, false)?;
        Ok(unlinkat(&folder, path.split().1, AtFlags::empty())?)
    }

    /// Removes an empty folder.
    pub(crate) fn remove_folder(&self, path: &RelPath) -> io::Result<()> {
        let folder = self.folder(path, false)?;
        Ok(unlinkat(&folder, path.split().1, AtFlags::REMOVEDIR)?)
    }

    /// Whether all that is below the folder at `path` would be within
    /// [`MAX_DEPTH`] if that folder had `components` components: a folder
    /// below it may have one less, so that a scan enters it.
    pub(crate) fn fits_at(&self, path: &RelPath, components: usize) -> io::Result<bool> {
        self.fits_below(&self.descend(Some(path.as_str()), false)?, components)
    }

    /// Goes no deeper than the limit.
    fn fits_below(&self, folder: &OwnedFd, components: usize) -> io::Result<bool> {
        for entry in Dir::read_from(folder)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let stat = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW)?;
            let fits = match FileType::from_raw_mode(stat.st_mode) {
                FileType::Directory if components + 1 < MAX_DEPTH => {
                    let flags =
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                    let below = openat(folder, name, flags, Mode::empty())?;
                    self.fits_below(&below, components + 1)?
                }
                FileType::Directory => false,
                _ => components < MAX_DEPTH,
            };
            if !fits {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Renames the file or folder at `from` to `to`, whose folder must be
    /// there, replacing a file or empty folder there as `rename` does, unless
    /// `replace` is false. What holds it, or a file below it, open goes with
    /// it, in one step for [`install`](Self::install) and
    /// [`remove`](Self::remove).
    pub(crate) fn rename(&self, from: &RelPath, to: &RelPath, replace: bool) -> io::Result<()> {
        let (old, new) = (self.folder(from, false)?, self.folder(to, false)?);
        let flags = match replace {
            true => RenameFlags::empty(),
            false => RenameFlags::NOREPLACE,
        };
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        renameat_with(&old, from.split().1, &new, to.split().1, flags)?;
        for (held, _) in open.values_mut() {
            if let Some(moved) = held.moved(from, to) {
                *held = moved;
            }
        }
        Ok(())
    }

    /// The attributes of the root folder, through the descriptor that was
    /// opened: they hold after the folder was moved to another path.
    pub(crate) fn root_stat(&self) -> io::Result<Stat> {
        Ok(fstat(&self.root)?)
    }

    /// The space of the file system of the root, through its descriptor, as
    /// [`root_stat`](Self::root_stat).
    pub(crate) fn root_space(&self) -> io::Result<StatVfs> {
        Ok(fstatvfs(&self.root)?)
    }

    /// Whether the folder at `path` is still the root that was opened.
    pub fn is_at(&self, path: &Path) -> bool {
        match (path.symlink_metadata(), fstat(&self.root)) {
            (Ok(found), Ok(root)) => found.dev() == root.st_dev && found.ino() == root.st_ino,
            _ => false,
        }
    }

    /// Whether the root holds nothing but stand-ins and folders of them: none
    /// of that is content of an account.
    pub fn is_empty(&self) -> io::Result<bool> {
        Ok(self.entries_if_only_stand_ins(&self.root, 0)?.is_some())
    }

    /// The number of entries of `folder`, if each is a stand-in or a folder
    /// that is not empty and passes this too.
    fn entries_if_only_stand_ins(
        &self,
        folder: &OwnedFd,
        depth: usize,
    ) -> io::Result<Option<usize>> {
        let mut entries = 0;
        for entry in Dir::read_from(folder)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let Ok(name) = name.to_str() else {
                return Ok(None);
            };
            let stat = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW)?;
            let ours = match FileType::from_raw_mode(stat.st_mode) {
                FileType::Directory if depth < MAX_DEPTH && stat.st_dev == self.device => {
                    let flags =
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                    // One that cannot be read may hold anything.
                    openat(folder, name, flags, Mode::empty())
                        .map_err(io::Error::from)
                        .and_then(|below| self.entries_if_only_stand_ins(&below, depth + 1))
                        .is_ok_and(|below| below.is_some_and(|below| below > 0))
                }
                _ => {
                    name.ends_with(STAND_IN_SUFFIX)
                        && read_in(folder, name)
                            .and_then(digest_of)
                            .is_ok_and(|digest| digest == stand_in_digest())
                }
            };
            if !ours {
                return Ok(None);
            }
            entries += 1;
        }
        Ok(Some(entries))
    }

    /// Creates a stand-in at `path`, and its folders, unless something is
    /// there. It appears complete or not at all: a part of one would pass for
    /// a file of the user's.
    pub fn add_stand_in(&self, path: &RelPath) -> io::Result<()> {
        // Looked for first, so that nothing is written for one that is there.
        match self.folder(path, false) {
            Ok(folder) => match statat(&folder, path.split().1, AtFlags::SYMLINK_NOFOLLOW) {
                Err(Errno::NOENT) => {}
                Ok(_) => return Ok(()),
                Err(error) => return Err(error.into()),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut temporary = self.temporary(path)?;
        temporary.file.write_all(STAND_IN)?;
        temporary.file.sync_all()?;
        match renameat_with(
            &temporary.folder,
            temporary.name.as_str(),
            &temporary.folder,
            path.split().1,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => temporary.armed = false,
            Err(Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    /// Removes the folder at `path` if it holds nothing but empty folders, so
    /// that no content can be lost. Says whether it is gone.
    pub fn remove_empty_folders(&self, path: &RelPath) -> bool {
        let removed = || -> io::Result<()> {
            let parent = self.folder(path, false)?;
            self.remove_empty_below(&parent, path.split().1, 0)
        };
        removed().is_ok()
    }

    fn remove_empty_below(&self, parent: &OwnedFd, name: &str, depth: usize) -> io::Result<()> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let folder = openat(parent, name, flags, Mode::empty())?;
        if depth >= MAX_DEPTH || fstat(&folder)?.st_dev != self.device {
            return Err(io::Error::other("the folder is left alone"));
        }
        for entry in Dir::read_from(&folder)? {
            let entry = entry?;
            let below = entry.file_name();
            if !matches!(below.to_bytes(), b"." | b"..") {
                // Anything but a folder ends this.
                let below = below.to_str().map_err(io::Error::other)?;
                self.remove_empty_below(&folder, below, depth + 1)?;
            }
        }
        // Fails if something appeared meanwhile.
        Ok(unlinkat(parent, name, AtFlags::REMOVEDIR)?)
    }

    /// Finds the regular files below the root, without following a symlink,
    /// opening anything but folders or entering another file system. What
    /// cannot be used is a problem in the result and does not stop the scan;
    /// what vanishes meanwhile is not.
    pub fn scan(&self) -> Scan {
        let mut scan = Scan::default();
        let mut folders = vec![(None, 0)];
        while let Some((folder, depth)) = folders.pop() {
            let folder: Option<RelPath> = folder;
            if let Err(error) = self.scan_folder(folder.as_ref(), depth, &mut folders, &mut scan) {
                if folder.is_none() || !vanished(&error) {
                    let path = folder.as_ref().map_or("", RelPath::as_str);
                    scan.problems.push((path.into(), error));
                }
            }
        }
        scan
    }

    /// Adds the files of one folder to `scan` and its folders to `folders`.
    /// `depth` is the number of components of `path`.
    fn scan_folder(
        &self,
        path: Option<&RelPath>,
        depth: usize,
        folders: &mut Vec<(Option<RelPath>, usize)>,
        scan: &mut Scan,
    ) -> io::Result<()> {
        if depth >= MAX_DEPTH {
            return Err(io::Error::other("the folder is too deep in the drive"));
        }
        let folder = self.descend(path.map(RelPath::as_str), false)?;
        // Only folders are compared: on an overlay file system a file may
        // have another device than the folder it is in.
        if fstat(&folder)?.st_dev != self.device {
            return Err(io::Error::other("the folder is on another file system"));
        }
        for entry in Dir::read_from(&folder)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let on_disk = || {
                Path::new(path.map_or("", RelPath::as_str)).join(OsStr::from_bytes(name.to_bytes()))
            };
            // Not the entry's own type, which some file systems leave out.
            let kind = match statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => FileType::from_raw_mode(stat.st_mode),
                Err(Errno::NOENT) => continue,
                Err(error) => {
                    scan.problems.push((on_disk(), error.into()));
                    continue;
                }
            };
            if left_out(name.to_bytes(), kind) {
                continue;
            }
            let child = name.to_str().ok().and_then(|n| RelPath::child(path, n));
            match child {
                None => {
                    let error = io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the name is not UTF-8, so it cannot be synced",
                    );
                    scan.problems.push((on_disk(), error));
                }
                Some(child) if kind == FileType::Directory => {
                    folders.push((Some(child), depth + 1));
                }
                Some(child) => scan.files.push(child),
            }
        }
        Ok(())
    }

    /// The folder at `path` (`None` for the root), if a scan would enter it.
    pub(crate) fn folder_to_watch(&self, path: Option<&RelPath>) -> io::Result<OwnedFd> {
        let folder = self.descend(path.map(RelPath::as_str), false)?;
        if fstat(&folder)?.st_dev != self.device {
            return Err(io::Error::other("the folder is on another file system"));
        }
        Ok(folder)
    }

    /// What is at `path`, without following a symlink; `None` when there is
    /// nothing. Opens folders only.
    pub(crate) fn stat(&self, path: &RelPath) -> io::Result<Option<Stat>> {
        let stat = self
            .folder(path, false)
            .and_then(|folder| Ok(statat(&folder, path.split().1, AtFlags::SYMLINK_NOFOLLOW)?));
        match stat {
            Ok(stat) => Ok(Some(stat)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The entries of the folder at `path` (`None` for the root), if a scan
    /// would enter it: none if it is not there. A name that is not UTF-8 is
    /// left out.
    pub(crate) fn list(&self, path: Option<&RelPath>) -> io::Result<Vec<(String, Stat)>> {
        let folder = match self.folder_to_watch(path) {
            Ok(folder) => folder,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut entries = Vec::new();
        for entry in Dir::read_from(&folder)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if matches!(name, "." | "..") {
                continue;
            }
            match statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => entries.push((name.to_owned(), stat)),
                Err(Errno::NOENT) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(entries)
    }

    /// Where the symlink at `path` points.
    pub(crate) fn read_link(&self, path: &RelPath) -> io::Result<CString> {
        let folder = self.folder(path, false)?;
        Ok(readlinkat(&folder, path.split().1, Vec::new())?)
    }

    /// The folder holding `path`.
    fn folder(&self, path: &RelPath, create: bool) -> io::Result<OwnedFd> {
        self.descend(path.split().0, create)
    }

    /// The folder at `path` (`None` for the root), one component at a time so
    /// that a symlink anywhere in it is an error.
    fn descend(&self, path: Option<&str>, create: bool) -> io::Result<OwnedFd> {
        let mut folder = self.root.try_clone()?;
        for name in path.into_iter().flat_map(|path| path.split('/')) {
            if create {
                match mkdirat(&folder, name, permission_bits()) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            folder = openat(&folder, name, flags, Mode::empty())?;
        }
        Ok(folder)
    }

    /// Opens a regular file for reading; `None` when there is nothing there.
    pub fn read(&self, path: &RelPath) -> io::Result<Option<File>> {
        let opened = self
            .folder(path, false)
            .and_then(|folder| read_in(&folder, path.split().1));
        match opened {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn digest(&self, path: &RelPath) -> io::Result<Option<Digest>> {
        self.read(path)?.map(digest_of).transpose()
    }

    /// Opens the regular file at `path` with `access`, one of
    /// [`OFlags::RDONLY`], [`OFlags::WRONLY`] and [`OFlags::RDWR`], for a
    /// mount. Creates and truncates nothing.
    pub(crate) fn open_file(&self, path: &RelPath, access: OFlags) -> io::Result<File> {
        open_in(&self.folder(path, false)?, path.split().1, access)
    }

    /// Makes the folders that `path` is in, where they are not there.
    pub(crate) fn make_parents(&self, path: &RelPath) -> io::Result<()> {
        self.folder(path, true).map(drop)
    }

    /// A new, empty file at `path` with the permissions `mode`, open with
    /// `access`. Fails if anything is there. Its folder must be there.
    pub(crate) fn create_file(
        &self,
        path: &RelPath,
        access: OFlags,
        mode: u32,
    ) -> io::Result<File> {
        let folder = self.folder(path, false)?;
        let mode = Mode::from_raw_mode(mode) & permission_bits();
        let flags = access | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = openat(&folder, path.split().1, flags, mode)?;
        // Not narrowed by the service's umask: the caller's is in `mode`.
        fchmod(&file, mode)?;
        Ok(file.into())
    }

    /// A new folder at `path` with the permissions `mode`. Fails if anything
    /// is there. The folder it is in must be there.
    pub(crate) fn create_folder(&self, path: &RelPath, mode: u32) -> io::Result<()> {
        let folder = self.folder(path, false)?;
        mkdirat(
            &folder,
            path.split().1,
            Mode::from_raw_mode(mode) & permission_bits(),
        )?;
        self.set_mode(path, mode)
    }

    /// Sets the permissions of the file or folder at `path`.
    pub(crate) fn set_mode(&self, path: &RelPath, mode: u32) -> io::Result<()> {
        let folder = self.folder(path, false)?;
        // A handle of any file, also one without read permission.
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = openat(&folder, path.split().1, flags, Mode::empty())?;
        let kind = FileType::from_raw_mode(fstat(&file)?.st_mode);
        if !matches!(kind, FileType::RegularFile | FileType::Directory) {
            return Err(Errno::OPNOTSUPP.into());
        }
        let file = format!("/proc/self/fd/{}", file.as_raw_fd());
        Ok(chmod(file, Mode::from_raw_mode(mode) & permission_bits())?)
    }

    /// As `lchown`.
    pub(crate) fn set_owner(
        &self,
        path: &RelPath,
        user: Option<u32>,
        group: Option<u32>,
    ) -> io::Result<()> {
        let folder = self.folder(path, false)?;
        let (user, group) = (user.map(Uid::from_raw), group.map(Gid::from_raw));
        let flags = AtFlags::SYMLINK_NOFOLLOW;
        Ok(chownat(&folder, path.split().1, user, group, flags)?)
    }

    /// Sets the times of what is at `path` (`None` for the root), of a
    /// symlink itself.
    pub(crate) fn set_times(&self, path: Option<&RelPath>, times: &Timestamps) -> io::Result<()> {
        let (folder, name) = match path {
            Some(path) => (self.folder(path, false)?, path.split().1),
            None => (self.root.try_clone()?, "."),
        };
        Ok(utimensat(&folder, name, times, AtFlags::SYMLINK_NOFOLLOW)?)
    }

    /// Makes what the folder at `path` (`None` for the root) holds survive a
    /// power failure. Nothing to do if it is not there.
    pub(crate) fn sync_dir(&self, path: Option<&RelPath>) -> io::Result<()> {
        match self.descend(path.map(RelPath::as_str), false) {
            Ok(folder) => Ok(fsync(folder)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Makes what the folder of `path` now holds survive a power failure.
    pub fn sync_folder(&self, path: &RelPath) -> io::Result<()> {
        Ok(fsync(self.folder(path, false)?)?)
    }

    /// A new file in the folder of `path`, created if needed. It is no more
    /// readable than the file at `path`, or has the usual permissions of a
    /// new file if there is none.
    pub fn temporary(&self, path: &RelPath) -> io::Result<Temporary> {
        let folder = self.folder(path, true)?;
        let usual = permission_bits() - (Mode::XUSR | Mode::XGRP | Mode::XOTH);
        let mode = permissions_in(&folder, path.split().1)?.unwrap_or(usual);
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        loop {
            let name = unused_name();
            match openat(&folder, name.as_str(), flags, mode) {
                Ok(file) => {
                    return Ok(Temporary {
                        folder,
                        name,
                        file: file.into(),
                        armed: true,
                    })
                }
                Err(Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Puts a download (`content`) at `path`. Whatever was there is deleted
    /// only if it is `replaces` or the same content; anything else, such as
    /// a save made during the download, moves to a conflict copy whose path
    /// is returned. The download takes over the permissions of the file it
    /// replaces. `taken` names paths not to use although they are not on
    /// disk. A file that is [held open](Self::hold_open) is not replaced.
    pub fn install(
        &self,
        mut download: Temporary,
        content: &Digest,
        path: &RelPath,
        replaces: Option<&Digest>,
        taken: &dyn Fn(&RelPath) -> bool,
    ) -> io::Result<Installed> {
        download.file.sync_all()?;
        let name = path.split().1;
        let (folder, temporary) = (&download.folder, download.name.as_str());
        let rename = |flags| renameat_with(folder, temporary, folder, name, flags);
        loop {
            match rename(RenameFlags::NOREPLACE) {
                Ok(()) => {
                    download.armed = false;
                    return Ok(Installed::Done);
                }
                Err(Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            if let Some(mode) = permissions_in(folder, name)? {
                fchmod(&download.file, mode)?;
            }
            // Swap rather than replace, then look at what came out: a check
            // made before the rename could miss a save in between.
            match self.unless_open(path, || rename(RenameFlags::EXCHANGE)) {
                None => return Ok(Installed::Open),
                Some(Ok(())) => break,
                Some(Err(Errno::NOENT)) => {}
                Some(Err(error)) => return Err(error.into()),
            }
        }
        // The temporary name now holds the user's file.
        download.armed = false;
        let displaced = read_in(folder, temporary).and_then(digest_of);
        if displaced.is_ok_and(|old| old == *content || Some(&old) == replaces) {
            unlinkat(folder, temporary, AtFlags::empty())?;
            return Ok(Installed::Done);
        }
        match keep_as_conflict(folder, temporary, path, taken) {
            Ok(copy) => Ok(Installed::KeptBoth(copy)),
            Err(error) => {
                // Put the user's file back; the download is what goes.
                rename(RenameFlags::EXCHANGE)?;
                // Unless it was saved again, and that is what came out.
                let out = read_in(folder, temporary).and_then(digest_of);
                download.armed = out.is_ok_and(|out| out == *content);
                Err(error)
            }
        }
    }

    /// Deletes the file at `path` if its content is `content`. The file
    /// moves aside before the check, so a save in between is kept, and so is
    /// one made while it is aside. A file that is
    /// [held open](Self::hold_open) stays where it is.
    pub fn remove(
        &self,
        path: &RelPath,
        content: &Digest,
        taken: &dyn Fn(&RelPath) -> bool,
    ) -> io::Result<Removal> {
        let folder = self.folder(path, false)?;
        let name = path.split().1;
        let aside = unused_name();
        let moved = self.unless_open(path, || {
            renameat_with(
                &folder,
                name,
                &folder,
                aside.as_str(),
                RenameFlags::NOREPLACE,
            )
        });
        match moved {
            Some(moved) => moved?,
            None => return Ok(Removal::Open),
        }
        #[cfg(test)]
        tests::run_while_aside();
        let found = read_in(&folder, &aside).and_then(digest_of);
        if found.is_ok_and(|found| found == *content) {
            unlinkat(&folder, aside.as_str(), AtFlags::empty())?;
            return match statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) {
                Err(Errno::NOENT) => Ok(Removal::Removed),
                // Saved again meanwhile.
                Ok(_) => Ok(Removal::Kept),
                Err(error) => Err(error.into()),
            };
        }
        match renameat_with(
            &folder,
            aside.as_str(),
            &folder,
            name,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => Ok(Removal::Kept),
            // Saved again meanwhile: keep both.
            Err(Errno::EXIST) => {
                keep_as_conflict(&folder, &aside, path, taken).map(Removal::KeptBoth)
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// Moves `from` to the first free conflict name of `path`.
fn keep_as_conflict(
    folder: &OwnedFd,
    from: &str,
    path: &RelPath,
    taken: &dyn Fn(&RelPath) -> bool,
) -> io::Result<RelPath> {
    for number in 1.. {
        let name = conflict_name(path.split().1, number);
        let copy = path.sibling(&name);
        if taken(&copy) {
            continue;
        }
        match renameat_with(folder, from, folder, name.as_str(), RenameFlags::NOREPLACE) {
            Ok(()) => return Ok(copy),
            Err(Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    unreachable!("a folder cannot hold every number")
}

/// Read, write and execute for everyone; the umask narrows it on creation.
fn permission_bits() -> Mode {
    Mode::RWXU | Mode::RWXG | Mode::RWXO
}

/// The permissions of a regular file, without set-user-ID and the like: they
/// must not pass to content from the remote. `None` for anything else.
fn permissions_in(folder: &OwnedFd, name: &str) -> io::Result<Option<Mode>> {
    match statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile => {
            Ok(Some(Mode::from_raw_mode(stat.st_mode) & permission_bits()))
        }
        Ok(_) | Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn read_in(folder: &OwnedFd, name: &str) -> io::Result<File> {
    open_in(folder, name, OFlags::RDONLY)
}

fn open_in(folder: &OwnedFd, name: &str, access: OFlags) -> io::Result<File> {
    // Checked before opening too, since opening a device can have effects.
    let kind = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode;
    if FileType::from_raw_mode(kind) != FileType::RegularFile {
        return Err(io::Error::other("not a regular file"));
    }
    // NONBLOCK: a pipe swapped in meanwhile must not hang the open.
    let flags = access | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(openat(folder, name, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok(file)
}

fn digest_of(mut file: File) -> io::Result<Digest> {
    let mut hashing = Hashing::new(io::sink());
    io::copy(&mut file, &mut hashing)?;
    Ok(hashing.digest())
}

/// A file left behind by a crash keeps this name and is never deleted: it
/// may hold the user's content.
pub fn unused_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let process = std::process::id();
    format!("{TEMPORARY_PREFIX}{process}-{number}{TEMPORARY_SUFFIX}")
}

#[cfg(test)]
pub mod tests {
    use std::cell::RefCell;

    use super::*;

    type Hook = Box<dyn FnOnce()>;

    thread_local! {
        static WHILE_ASIDE: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// Runs `hook` once, when the next [`Tree::remove`] on this thread has
    /// moved the file aside and not yet looked at it.
    pub fn while_next_aside(hook: impl FnOnce() + 'static) {
        WHILE_ASIDE.set(Some(Box::new(hook)));
    }

    pub fn run_while_aside() {
        if let Some(hook) = WHILE_ASIDE.take() {
            hook();
        }
    }

    #[test]
    fn exactly_the_given_size_is_read() {
        let read = |size| {
            let mut read = Vec::new();
            let result = Exactly::new(&b"12345"[..], size).read_to_end(&mut read);
            (result.map_err(|error| error.kind()), read)
        };
        // A file that grew is read as far as it went before.
        assert_eq!(read(3), (Ok(3), b"123".to_vec()));
        assert_eq!(read(5), (Ok(5), b"12345".to_vec()));
        assert_eq!(read(0), (Ok(0), Vec::new()));
        // One that shrank is not taken for complete.
        assert_eq!(read(6).0, Err(io::ErrorKind::UnexpectedEof));
    }

    #[test]
    fn conflict_names_keep_the_extension_and_fit() {
        for (name, number, expected) in [
            ("a.txt", 1, "a (conflicted copy).txt"),
            ("a.txt", 2, "a (conflicted copy 2).txt"),
            ("a.tar.gz", 1, "a.tar (conflicted copy).gz"),
            ("Makefile", 1, "Makefile (conflicted copy)"),
            (".bashrc", 1, ".bashrc (conflicted copy)"),
        ] {
            assert_eq!(conflict_name(name, number), expected);
        }
        for name in [
            "x".repeat(255),
            format!("{}.txt", "é".repeat(125)),
            format!("a.{}", "é".repeat(126)),
        ] {
            let copy = conflict_name(&name, u32::MAX);
            assert!(copy.len() <= NAME_MAX, "{copy}");
            assert!(copy.contains(" (conflicted copy 4294967295)"), "{copy}");
        }
    }

    #[test]
    fn a_file_held_open_is_neither_replaced_nor_removed() {
        let dir = tempfile::tempdir().unwrap();
        let tree = Tree::open(dir.path()).unwrap();
        let path = RelPath::new("a.txt").unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "old").unwrap();
        let old = tree.digest(&path).unwrap().unwrap();
        let (first, second) = (tree.hold_open(&path), tree.hold_open(&path));
        drop(first);

        let mut download = tree.temporary(&path).unwrap();
        download.file.write_all(b"new").unwrap();
        let new = Sha256::digest(b"new").into();
        let installed = tree.install(download, &new, &path, Some(&old), &|_| false);
        assert_eq!(installed.unwrap(), Installed::Open);
        let removal = tree.remove(&path, &old, &|_| false).unwrap();
        assert_eq!(removal, Removal::Open);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        drop(second);
        let removal = tree.remove(&path, &old, &|_| false).unwrap();
        assert_eq!(removal, Removal::Removed);
    }

    #[test]
    fn a_file_changed_before_its_removal_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let tree = Tree::open(dir.path()).unwrap();
        let path = RelPath::new("a.txt").unwrap();
        std::fs::write(dir.path().join("a.txt"), "synced").unwrap();
        let synced = tree.digest(&path).unwrap().unwrap();
        std::fs::write(dir.path().join("a.txt"), "changed").unwrap();
        let removal = tree.remove(&path, &synced, &|_| false).unwrap();
        assert_eq!(removal, Removal::Kept);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "changed"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_saved_again_during_its_removal_is_kept_beside_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let tree = Tree::open(dir.path()).unwrap();
        let path = RelPath::new("a.txt").unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "synced").unwrap();
        let synced = tree.digest(&path).unwrap().unwrap();
        std::fs::write(&file, "first save").unwrap();
        let again = file.clone();
        while_next_aside(move || std::fs::write(again, "second save").unwrap());
        let removal = tree.remove(&path, &synced, &|_| false).unwrap();
        let copy = RelPath::new("a (conflicted copy).txt").unwrap();
        assert_eq!(removal, Removal::KeptBoth(copy.clone()));
        let read = |name| std::fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(read("a.txt"), "second save");
        assert_eq!(read(copy.as_str()), "first save");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    /// The files and the paths of the problems, sorted.
    fn scanned(tree: &Tree) -> (Vec<String>, Vec<PathBuf>) {
        let scan = tree.scan();
        let mut files: Vec<_> = scan.files.into_iter().map(|path| path.0).collect();
        let mut problems: Vec<_> = scan.problems.into_iter().map(|(path, _)| path).collect();
        files.sort();
        problems.sort();
        (files, problems)
    }

    #[test]
    fn a_scan_reports_a_folder_below_the_depth_limit() {
        let dir = tempfile::tempdir().unwrap();
        let deepest = vec!["d"; MAX_DEPTH - 1].join("/");
        std::fs::create_dir_all(dir.path().join(&deepest).join("below")).unwrap();
        for file in ["a.txt".into(), format!("{deepest}/b.txt")] {
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        std::fs::write(dir.path().join(&deepest).join("below/c.txt"), "").unwrap();
        let (files, problems) = scanned(&Tree::open(dir.path()).unwrap());
        assert_eq!(files, ["a.txt".to_owned(), format!("{deepest}/b.txt")]);
        assert_eq!(problems, [Path::new(&deepest).join("below")]);
    }

    #[test]
    fn a_scan_reports_a_folder_it_cannot_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let closed = dir.path().join("closed");
        std::fs::create_dir(&closed).unwrap();
        std::fs::write(dir.path().join("a.txt"), "").unwrap();
        let mode = |mode| std::fs::set_permissions(&closed, PermissionsExt::from_mode(mode));
        mode(0o000).unwrap();
        // Root may read it all the same.
        let unreadable = std::fs::read_dir(&closed).is_err();
        let (files, problems) = scanned(&Tree::open(dir.path()).unwrap());
        mode(0o700).unwrap();
        assert_eq!(files, ["a.txt"]);
        assert_eq!(problems.len(), usize::from(unreadable));
    }

    #[test]
    fn a_scan_does_not_enter_another_file_system() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("mounted")).unwrap();
        std::fs::write(dir.path().join("mounted/a.txt"), "").unwrap();
        let mut tree = Tree::open(dir.path()).unwrap();
        assert_eq!(scanned(&tree).0, ["mounted/a.txt"]);
        // A mount needs privileges, so the root is what differs here.
        tree.device += 1;
        assert_eq!(scanned(&tree), (vec![], vec![PathBuf::new()]));
    }
}
