//! File access below a drive's root that never follows a symlink and never
//! overwrites content it has not looked at.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{
    fchmod, fsync, mkdirat, open, openat, renameat_with, statat, unlinkat, AtFlags, FileType, Mode,
    OFlags, RenameFlags,
};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

pub type Digest = [u8; 32];

/// The longest file name Linux file systems take, in bytes.
const NAME_MAX: usize = 255;

/// A checked path below the root: no empty, `.` or `..` component, no NUL,
/// not absolute.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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
}

pub struct Tree {
    root: OwnedFd,
}

impl Tree {
    pub fn open(root: &Path) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        Ok(Self {
            root: open(root, flags, Mode::empty())?,
        })
    }

    /// The folder holding `path`, one component at a time so that a symlink
    /// anywhere in it is an error.
    fn folder(&self, path: &RelPath, create: bool) -> io::Result<OwnedFd> {
        let mut folder = self.root.try_clone()?;
        for name in path.split().0.into_iter().flat_map(|f| f.split('/')) {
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
    /// disk.
    pub fn install(
        &self,
        mut download: Temporary,
        content: &Digest,
        path: &RelPath,
        replaces: Option<&Digest>,
        taken: &dyn Fn(&RelPath) -> bool,
    ) -> io::Result<Option<RelPath>> {
        download.file.sync_all()?;
        let name = path.split().1;
        let (folder, temporary) = (&download.folder, download.name.as_str());
        let rename = |flags| renameat_with(folder, temporary, folder, name, flags);
        loop {
            match rename(RenameFlags::NOREPLACE) {
                Ok(()) => {
                    download.armed = false;
                    return Ok(None);
                }
                Err(Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            if let Some(mode) = permissions_in(folder, name)? {
                fchmod(&download.file, mode)?;
            }
            // Swap rather than replace, then look at what came out: a check
            // made before the rename could miss a save in between.
            match rename(RenameFlags::EXCHANGE) {
                Ok(()) => break,
                Err(Errno::NOENT) => {}
                Err(error) => return Err(error.into()),
            }
        }
        // The temporary name now holds the user's file.
        download.armed = false;
        let displaced = read_in(folder, temporary).and_then(digest_of);
        if displaced.is_ok_and(|old| old == *content || Some(&old) == replaces) {
            unlinkat(folder, temporary, AtFlags::empty())?;
            return Ok(None);
        }
        match keep_as_conflict(folder, temporary, path, taken) {
            Ok(copy) => Ok(Some(copy)),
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
    /// one made while it is aside.
    pub fn remove(
        &self,
        path: &RelPath,
        content: &Digest,
        taken: &dyn Fn(&RelPath) -> bool,
    ) -> io::Result<Removal> {
        let folder = self.folder(path, false)?;
        let name = path.split().1;
        let aside = unused_name();
        renameat_with(
            &folder,
            name,
            &folder,
            aside.as_str(),
            RenameFlags::NOREPLACE,
        )?;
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
    // Checked before opening too, since opening a device can have effects.
    let kind = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode;
    if FileType::from_raw_mode(kind) != FileType::RegularFile {
        return Err(io::Error::other("not a regular file"));
    }
    // NONBLOCK: a pipe swapped in meanwhile must not hang the open.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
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
    format!(".tuna-clouddrive-{}-{number}.tmp", std::process::id())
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
}
