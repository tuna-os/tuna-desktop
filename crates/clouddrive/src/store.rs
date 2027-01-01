//! What a drive must remember across a restart: its pins and bases, and
//! whether new local files are held, in one private file outside the drive.
//!
//! A wrong base can make the drive delete a local file as remotely deleted,
//! so a file that is not certainly this drive's supplies nothing at all.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use rustix::fs::{renameat_with, OFlags, RenameFlags, CWD};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

use crate::engine::Revision;
use crate::tree::{unused_name, Digest, RelPath};

const VERSION: u32 = 2;

/// The version both sides last agreed on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Base {
    #[serde(with = "revision")]
    pub revision: Revision,
    #[serde(with = "hex")]
    pub digest: Digest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<Base>,
}

pub type Entries = BTreeMap<RelPath, Entry>;

/// What folder pins add to the entries.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderPins {
    /// The folders kept on this device.
    #[serde(default)]
    pub folders: BTreeSet<RelPath>,
    /// Files below one that the person freed, so that it does not keep them.
    #[serde(default)]
    pub freed: BTreeSet<RelPath>,
    /// Pinned entries without a base that are conflict copies still to be
    /// uploaded.
    #[serde(default)]
    pub copies: BTreeSet<RelPath>,
}

impl FolderPins {
    fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.freed.is_empty() && self.copies.is_empty()
    }
}

/// The whole file. `E` is [`Entries`], or a reference to them to write.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contents<E> {
    version: u32,
    identity: String,
    root: String,
    local_files_held: bool,
    items: E,
    /// Left out when empty, so that a store without one stays readable by an
    /// older build.
    #[serde(default, skip_serializing_if = "FolderPins::is_empty")]
    folder_pins: FolderPins,
}

pub struct Store {
    /// Without symlinks.
    folder: PathBuf,
    name: OsString,
    identity: String,
    root: String,
    /// What the file is known to hold; `None` after a failed save.
    saved: Option<(Entries, FolderPins, bool)>,
}

/// What [`Store::open`] found.
pub struct Opened {
    pub store: Store,
    pub entries: Entries,
    pub folder_pins: FolderPins,
    pub held: bool,
    /// Where a file that could not be trusted was moved.
    pub rejected: Option<PathBuf>,
}

impl Store {
    /// The store at `file`, whose folder must exist, for the drive at
    /// `root`, whose files are in `content`: canonical paths. If there is none that can be trusted, a new
    /// one with `held` is written at once: found out again after a restart,
    /// `held` could be wrong.
    pub fn open(
        file: &Path,
        root: &Path,
        content: &Path,
        identity: &str,
        held: bool,
    ) -> io::Result<Opened> {
        let invalid = |text| io::Error::new(io::ErrorKind::InvalidInput, text);
        let name = file
            .file_name()
            .ok_or_else(|| invalid("the store is not a file path"))?;
        let folder = match file.parent() {
            Some(folder) if folder != Path::new("") => folder.canonicalize()?,
            _ => Path::new(".").canonicalize()?,
        };
        let path = folder.join(name);
        if path.starts_with(root) || path.starts_with(content) {
            return Err(invalid("the store is inside the drive"));
        }
        let mut store = Self {
            name: name.to_owned(),
            folder,
            identity: identity.to_owned(),
            root: root
                .to_str()
                .ok_or_else(|| invalid("the drive's path is not UTF-8"))?
                .to_owned(),
            saved: None,
        };
        let found = read(&path)?;
        if let Some(found) = found.as_deref().and_then(|bytes| store.parse(bytes)) {
            let (entries, folder_pins, held) = found.clone();
            store.saved = Some(found);
            return Ok(Opened {
                store,
                entries,
                folder_pins,
                held,
                rejected: None,
            });
        }
        let rejected = found.map(|_| store.set_aside()).transpose()?;
        store.save(Entries::new(), FolderPins::default(), held)?;
        Ok(Opened {
            store,
            entries: Entries::new(),
            folder_pins: FolderPins::default(),
            held,
            rejected,
        })
    }

    /// The records and whether local files are held; `None` unless every part
    /// is valid and this drive's.
    fn parse(&self, bytes: &[u8]) -> Option<(Entries, FolderPins, bool)> {
        let contents: Contents<Entries> = serde_json::from_slice(bytes).ok()?;
        (contents.version == VERSION
            && contents.identity == self.identity
            && contents.root == self.root)
            .then_some((
                contents.items,
                contents.folder_pins,
                contents.local_files_held,
            ))
    }

    /// Moves the file to an unused name beside it.
    fn set_aside(&self) -> io::Result<PathBuf> {
        for number in 1.. {
            let mut name = self.name.clone();
            name.push(format!(".rejected-{number}"));
            let aside = self.folder.join(name);
            let from = self.folder.join(&self.name);
            match renameat_with(CWD, &from, CWD, &aside, RenameFlags::NOREPLACE) {
                Ok(()) => return Ok(aside),
                Err(Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
        }
        unreachable!("a folder cannot hold every number")
    }

    /// Replaces the file, unless it already has exactly this.
    pub fn save(
        &mut self,
        entries: Entries,
        folder_pins: FolderPins,
        held: bool,
    ) -> io::Result<()> {
        let new = (entries, folder_pins, held);
        if self.saved.as_ref() == Some(&new) {
            return Ok(());
        }
        // Unknown until all of it worked: the rename may have.
        self.saved = None;
        let bytes = serde_json::to_vec(&Contents {
            version: VERSION,
            identity: self.identity.clone(),
            root: self.root.clone(),
            local_files_held: held,
            items: &new.0,
            folder_pins: new.1.clone(),
        })?;
        replace(&self.folder, &self.name, &bytes)?;
        self.saved = Some(new);
        Ok(())
    }
}

/// The file's content; `None` if there is no file.
pub fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let opened = OpenOptions::new()
        .read(true)
        // NONBLOCK: a pipe must not hang the open.
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path);
    let mut file = match opened {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("the store is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// Puts a new private file at `name`, so that a crash leaves the old one or
/// the new one, whole.
pub fn replace(folder: &Path, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
    let (temporary, mut file) = loop {
        let path = folder.join(unused_name());
        let created = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path);
        match created {
            Ok(file) => break (path, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(&temporary, folder.join(name)));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    File::open(folder)?.sync_all()
}

mod revision {
    use super::*;

    pub fn serialize<S: serde::Serializer>(value: &Revision, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(value.as_str())
    }

    pub fn deserialize<'d, D: serde::Deserializer<'d>>(from: D) -> Result<Revision, D::Error> {
        String::deserialize(from).map(Revision::new)
    }
}

mod hex {
    use serde::de::Error;

    use super::*;

    pub fn serialize<S: serde::Serializer>(digest: &Digest, to: S) -> Result<S::Ok, S::Error> {
        let text: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        to.serialize_str(&text)
    }

    pub fn deserialize<'d, D: serde::Deserializer<'d>>(from: D) -> Result<Digest, D::Error> {
        parse(&String::deserialize(from)?).ok_or_else(|| D::Error::custom("not a SHA-256 digest"))
    }

    fn parse(text: &str) -> Option<Digest> {
        let mut digest = Digest::default();
        // Checked first: from_str_radix takes a sign.
        if text.len() != 2 * digest.len() || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        for (index, byte) in digest.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
        }
        Some(digest)
    }
}
