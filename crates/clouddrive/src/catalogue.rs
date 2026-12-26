//! What a listing told about each item, and the inode numbers a mount gave
//! out: what a mount of the drive needs to list its folders without a
//! download. [`crate::mount`] shows it.
//!
//! A mounted drive keeps both in a private file beside its store, so that
//! they are there offline and after a restart. It is only a cache: one that
//! is missing, damaged or not this drive's is replaced, and costs no local
//! file. Nothing here logs: names are private.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::store;
use crate::tree::RelPath;

const VERSION: u32 = 1;
/// No file may raise the shared counter further: it must not run out.
const MAX_INODE: u64 = 1 << 62;

/// 1 is the root's in a FUSE file system. Shared by all drives, so that a
/// drive opened again does not reuse a number.
static NEXT_INODE: AtomicU64 = AtomicU64::new(2);

/// A number that no item of the catalogue has or will have.
pub(crate) fn new_inode() -> u64 {
    NEXT_INODE.fetch_add(1, Ordering::Relaxed)
}

/// The file of the drive whose store is `store`.
pub(crate) fn catalogue_file(store: &Path) -> PathBuf {
    let mut file = OsString::from(store);
    file.push(".catalogue");
    file.into()
}

/// Where new numbers begin at `seconds` since the Unix epoch, with `saved` as
/// the mark of the file. Past every number of an earlier run whose file is
/// lost or could not be saved: the time, with room for a million numbers for
/// each second of it.
fn floor(saved: u64, seconds: u64) -> u64 {
    saved.max(seconds.min(MAX_INODE >> 20) << 20)
}

/// Raises the shared counter to the [`floor`] of now.
fn raise_inodes(saved: u64) {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let seconds = now.map_or(0, |now| now.as_secs());
    NEXT_INODE.fetch_max(floor(saved, seconds), Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CatalogueKind {
    Folder,
    File,
}

/// One item of the remote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogueEntry {
    /// Relative to the drive's root.
    pub path: String,
    pub kind: CatalogueKind,
    /// In bytes. `None` if unknown, which is not 0, and for a folder.
    pub size: Option<u64>,
    /// In seconds since the Unix epoch. `None` if unknown, and for a folder.
    pub modified: Option<i64>,
    /// Of a file: that of the last listing or of an upload since, so that it
    /// is known after a restart without a record.
    #[serde(default)]
    pub revision: Option<String>,
    /// Stays while each listing has the item, and is never given to another.
    pub inode: u64,
}

/// An item of a listing, before it has its number.
pub(crate) struct Listed {
    pub kind: CatalogueKind,
    pub size: Option<u64>,
    pub modified: Option<i64>,
    /// Of a file.
    pub revision: Option<String>,
}

/// What a mount shows at a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum NumberKind {
    File,
    Folder,
    Symlink,
}

impl From<CatalogueKind> for NumberKind {
    fn from(kind: CatalogueKind) -> Self {
        match kind {
            CatalogueKind::Folder => Self::Folder,
            CatalogueKind::File => Self::File,
        }
    }
}

/// The inode number a mount gave to a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Numbered {
    pub inode: u64,
    pub kind: NumberKind,
    /// The listing's, not one of the mount's own.
    pub listed: bool,
}

/// The whole file. `I` and `N` are lists, or what writes them.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contents<S, I, N, H> {
    version: u32,
    identity: S,
    root: S,
    /// Above every number given out so far.
    next_inode: u64,
    items: I,
    numbers: N,
    /// The [hidden marks](Catalogue::hide).
    #[serde(default)]
    hidden: H,
}

/// Where a catalogue is kept, and whose it is.
struct Kept {
    folder: PathBuf,
    name: OsString,
    identity: String,
    root: String,
}

/// Whether `path` is in `folder`, at any depth.
pub(crate) fn is_below(path: &RelPath, folder: &RelPath) -> bool {
    path.parents().any(|parent| parent == *folder)
}

#[derive(Default)]
pub(crate) struct Catalogue {
    entries: BTreeMap<RelPath, CatalogueEntry>,
    /// The numbers given out that `entries` does not tell.
    numbers: BTreeMap<RelPath, Numbered>,
    /// The files that a mount does not show, each with the revision that was
    /// hidden: `None` if this device knows of none on the remote.
    hidden: BTreeMap<RelPath, Option<String>>,
    /// `None` keeps it in memory only.
    kept: Option<Kept>,
    /// The file may lack something of this.
    changed: bool,
}

impl Catalogue {
    /// The catalogue kept in `file`, for the drive at `root`. Without a file
    /// that can be trusted it is empty, and [`save`](Self::save) replaces
    /// what is there.
    pub fn open(file: &Path, identity: &str, root: &Path) -> Self {
        let mut catalogue = Self::default();
        let (Some(folder), Some(name), Some(root)) =
            (file.parent(), file.file_name(), root.to_str())
        else {
            return catalogue;
        };
        let folder = if folder == Path::new("") {
            Path::new(".")
        } else {
            folder
        };
        let kept = Kept {
            folder: folder.to_owned(),
            name: name.to_owned(),
            identity: identity.to_owned(),
            root: root.to_owned(),
        };
        let found = store::read(file).ok().flatten();
        let saved = found.and_then(|bytes| catalogue.load(&bytes, &kept));
        raise_inodes(saved.unwrap_or(0));
        catalogue.changed = saved.is_none();
        catalogue.kept = Some(kept);
        catalogue
    }

    /// Takes what `bytes` holds and returns its high-water mark; `None`, and
    /// nothing taken, unless every part is valid and this drive's.
    fn load(&mut self, bytes: &[u8], kept: &Kept) -> Option<u64> {
        type Read = Contents<
            String,
            Vec<CatalogueEntry>,
            Vec<(RelPath, Numbered)>,
            Vec<(RelPath, Option<String>)>,
        >;
        let contents: Read = serde_json::from_slice(bytes).ok()?;
        let next = contents.next_inode;
        if contents.version != VERSION
            || contents.identity != kept.identity
            || contents.root != kept.root
            || next > MAX_INODE
        {
            return None;
        }
        let mut entries = BTreeMap::new();
        for entry in contents.items {
            entries.insert(RelPath::new(&entry.path)?, entry);
        }
        let numbers: BTreeMap<_, _> = contents.numbers.into_iter().collect();
        // A number belongs to one path.
        let mut owners = BTreeMap::new();
        let listed = entries.iter().map(|(path, e)| (path, e.inode));
        let given = numbers.iter().map(|(path, n)| (path, n.inode));
        for (path, inode) in listed.chain(given) {
            let owner = *owners.entry(inode).or_insert(path);
            if !(2..next).contains(&inode) || owner != path {
                return None;
            }
        }
        (self.entries, self.numbers) = (entries, numbers);
        self.hidden = contents.hidden.into_iter().collect();
        Some(next)
    }

    /// Writes the file, if something changed. A failure leaves the old one,
    /// and the next call tries again.
    pub fn save(&mut self) {
        let Some(kept) = self.kept.as_ref().filter(|_| self.changed) else {
            return;
        };
        let contents = Contents {
            version: VERSION,
            identity: kept.identity.as_str(),
            root: kept.root.as_str(),
            next_inode: NEXT_INODE.load(Ordering::Relaxed),
            items: self.entries.values().collect::<Vec<_>>(),
            numbers: self.numbers.iter().collect::<Vec<_>>(),
            hidden: self.hidden.iter().collect::<Vec<_>>(),
        };
        let saved = serde_json::to_vec(&contents)
            .map_err(io::Error::from)
            .and_then(|bytes| store::replace(&kept.folder, &kept.name, &bytes));
        self.changed = saved.is_err();
    }

    /// Replaces the content with that of a listing. An item that is gone
    /// loses its number: one back at its path is new. `local` tells what the
    /// drive has at a path, which a mount shows instead of the listing's
    /// item, so it keeps the number it had. An error keeps it too.
    pub fn update(
        &mut self,
        listed: BTreeMap<RelPath, Listed>,
        local: impl Fn(&RelPath) -> io::Result<Option<NumberKind>>,
    ) {
        let may_be_local =
            |path: &RelPath, kind| local(path).map_or(true, |found| found == Some(kind));
        let mut before = std::mem::take(&mut self.entries);
        // Items that are no longer at their path: of another kind, or gone.
        let mut replaced = Vec::new();
        let mut changed = false;
        // A mark stays while the listing has the revision it hid.
        let marks = self.hidden.len();
        self.hidden.retain(|path, hidden| {
            let item = listed.get(path);
            item.is_some_and(|item| item.kind == CatalogueKind::File && item.revision == *hidden)
        });
        changed |= marks != self.hidden.len();
        for (path, item) in listed {
            let old = before.remove(&path);
            let same = old.as_ref().filter(|old| old.kind == item.kind);
            let inode = same.map_or_else(new_inode, |old| old.inode);
            let entry = CatalogueEntry {
                path: path.as_str().to_owned(),
                kind: item.kind,
                size: item.size,
                modified: item.modified,
                revision: item.revision,
                inode,
            };
            changed |= old.as_ref() != Some(&entry);
            if let Some(old) = old.filter(|old| old.kind != entry.kind) {
                replaced.push((path.clone(), old));
            }
            self.entries.insert(path, entry);
        }
        changed |= !before.is_empty();
        replaced.extend(before);
        for (path, old) in replaced {
            let kind = NumberKind::from(old.kind);
            // A number of the mount's own for that kind comes first.
            let numbered = self.numbers.get(&path).is_some_and(|n| n.kind == kind);
            if !numbered && may_be_local(&path, kind) {
                let inode = old.inode;
                let listed = true;
                self.numbers.insert(
                    path,
                    Numbered {
                        inode,
                        kind,
                        listed,
                    },
                );
            }
        }
        let count = self.numbers.len();
        self.numbers.retain(|path, n| {
            let listed = self.entries.get(path);
            let listed = listed.is_some_and(|entry| NumberKind::from(entry.kind) == n.kind);
            if n.listed {
                // The listing's new number takes the place of its old one.
                !listed && may_be_local(path, n.kind)
            } else {
                may_be_local(path, n.kind) || listed && matches!(local(path), Ok(None))
            }
        });
        self.changed |= changed || count != self.numbers.len();
    }

    /// The numbers given out that the listing does not tell.
    pub fn numbers(&self) -> Vec<(RelPath, Numbered)> {
        let numbers = self.numbers.iter();
        numbers.map(|(path, n)| (path.clone(), *n)).collect()
    }

    /// Notes the number a mount shows at `path`.
    pub fn number(&mut self, path: &RelPath, numbered: Numbered) {
        let of_listing = self.entries.get(path).is_some_and(|entry| {
            entry.inode == numbered.inode && NumberKind::from(entry.kind) == numbered.kind
        });
        self.changed |= if of_listing {
            self.numbers.remove(path).is_some()
        } else {
            self.numbers.insert(path.clone(), numbered) != Some(numbered)
        };
    }

    /// The item a mount shows at `path`: none that is hidden.
    pub fn get(&self, path: &RelPath) -> Option<CatalogueEntry> {
        let entry = self.entries.get(path)?;
        (!self.is_hidden(path, entry)).then(|| entry.clone())
    }

    fn is_hidden(&self, path: &RelPath, entry: &CatalogueEntry) -> bool {
        entry.kind == CatalogueKind::File && self.is_marked(path)
    }

    /// Whether `path` has a [hidden mark](Self::hide), listed or not.
    pub fn is_marked(&self, path: &RelPath) -> bool {
        self.hidden.contains_key(path)
    }

    /// Whether the remote has, or may have, a folder at `path`: a listing had
    /// it, or a file below it has a [hidden mark](Self::hide).
    pub fn has_folder(&self, path: &RelPath) -> bool {
        let entry = self.entries.get(path);
        entry.is_some_and(|entry| entry.kind == CatalogueKind::Folder)
            || self.hidden.keys().any(|hidden| is_below(hidden, path))
    }

    /// Notes that an upload from here gave the file at `path` this
    /// `revision`. A mark, set while the upload ran, moves to it: nobody
    /// else changed the file.
    pub fn uploaded(&mut self, path: &RelPath, revision: &str) {
        let revision = Some(revision.to_owned());
        let entry = self.entries.get_mut(path);
        if let Some(entry) = entry.filter(|entry| entry.kind == CatalogueKind::File) {
            self.changed |= entry.revision != revision;
            entry.revision.clone_from(&revision);
        }
        if let Some(hidden) = self.hidden.get_mut(path) {
            self.changed |= *hidden != revision;
            *hidden = revision;
        }
    }

    /// Takes the file at `path`, which was removed or renamed here and is
    /// still on the remote, out of what a mount shows, until a listing has
    /// another `revision` of it or [`unhide`](Self::unhide).
    pub fn hide(&mut self, path: &RelPath, revision: Option<String>) {
        self.hidden.insert(path.clone(), revision);
        self.changed = true;
    }

    pub fn unhide(&mut self, path: &RelPath) {
        self.changed |= self.hidden.remove(path).is_some();
    }

    /// Takes the number of `path` from it: what is there next is another
    /// item. A listed item there gets a new one.
    pub fn renumber(&mut self, path: &RelPath) {
        if let Some(entry) = self.entries.get_mut(path) {
            entry.inode = new_inode();
            self.changed = true;
        }
        self.changed |= self.numbers.remove(path).is_some();
    }

    /// The items directly in `folder` (`None` for the root), by name.
    pub fn children(&self, folder: Option<&RelPath>) -> Vec<(String, CatalogueEntry)> {
        let prefix = folder.map_or_else(String::new, |folder| format!("{}/", folder.as_str()));
        // What is below a folder sorts together, soon after the folder.
        let after = folder.map_or(Bound::Unbounded, Bound::Excluded);
        let below = |path: &RelPath| path.as_str().starts_with(&prefix);
        self.entries
            .range::<RelPath, _>((after, Bound::Unbounded))
            .skip_while(|(path, _)| !below(path))
            .take_while(|(path, _)| below(path))
            .filter(|(path, entry)| !self.is_hidden(path, entry))
            .filter_map(|(path, entry)| {
                let name = path.as_str().strip_prefix(&prefix)?;
                (!name.contains('/')).then(|| (name.to_owned(), entry.clone()))
            })
            .collect()
    }

    /// Sorted by path, so a folder comes before what is in it.
    pub fn entries(&self) -> Vec<CatalogueEntry> {
        self.entries.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn children_are_the_items_directly_in_the_folder() {
        // Some of these sort between `docs` and what is in it, some after.
        let paths = [
            "docs",
            "docs b",
            "docs-old",
            "docs-old/x",
            "docs.txt",
            "docs/a",
            "docs/sub",
            "docs/sub/b",
            "docs/z",
            "docs0",
        ];
        let listed = paths.map(|path| {
            let item = Listed {
                kind: CatalogueKind::File,
                size: None,
                modified: None,
                revision: None,
            };
            (RelPath::new(path).unwrap(), item)
        });
        let mut catalogue = Catalogue::default();
        catalogue.update(listed.into_iter().collect(), |_| Ok(None));
        let names = |folder: Option<&str>| {
            let folder = folder.map(|folder| RelPath::new(folder).unwrap());
            let children = catalogue.children(folder.as_ref());
            children
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(None),
            ["docs", "docs b", "docs-old", "docs.txt", "docs0"]
        );
        assert_eq!(names(Some("docs")), ["a", "sub", "z"]);
        assert_eq!(names(Some("docs/sub")), ["b"]);
        assert!(names(Some("docs0")).is_empty());
        assert!(names(Some("gone")).is_empty());
    }

    #[test]
    fn a_file_is_trusted_only_as_a_whole_and_for_its_drive() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("catalogue");
        let open = |identity| Catalogue::open(&file, identity, Path::new("/root"));
        let mut catalogue = open("mine");
        let item = Listed {
            kind: CatalogueKind::File,
            size: Some(3),
            modified: None,
            revision: None,
        };
        let path = RelPath::new("a").unwrap();
        catalogue.update([(path.clone(), item)].into(), |_| Ok(None));
        catalogue.save();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert_eq!(open("mine").entries(), catalogue.entries());
        assert!(open("another").entries().is_empty());

        let inode = format!("\"inode\":{}", catalogue.get(&path).unwrap().inode);
        for damaged in [
            saved.replace("\"version\":1", "\"version\":2"),
            saved.replace("\"a\"", "\"../a\""),
            saved.replace(&inode, "\"inode\":1"),
            saved.replace(&inode, &format!("\"inode\":{}", u64::MAX)),
            saved[..saved.len() - 1].to_owned(),
        ] {
            assert_ne!(damaged, saved);
            std::fs::write(&file, &damaged).unwrap();
            assert!(open("mine").entries().is_empty(), "{damaged}");
        }
    }

    #[test]
    fn new_numbers_start_no_lower_than_the_time() {
        let seconds = 1_800_000_000;
        // Without a file, or with a mark from before the clock moved on.
        assert_eq!(floor(0, seconds), seconds << 20);
        assert_eq!(floor(7, seconds), seconds << 20);
        // A mark above the time stays.
        let mark = (seconds << 20) + 1;
        assert_eq!(floor(mark, seconds), mark);
        // A clock far ahead does not use up the counter.
        assert_eq!(floor(0, u64::MAX), MAX_INODE);
    }

    #[test]
    fn new_numbers_are_above_the_saved_high_water_mark() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("catalogue");
        // Far above what the time alone gives.
        let mark = MAX_INODE - (1 << 32);
        let saved = format!(
            r#"{{"version":1,"identity":"i","root":"/r","next_inode":{mark},"items":[],"numbers":[]}}"#
        );
        std::fs::write(&file, saved).unwrap();
        Catalogue::open(&file, "i", Path::new("/r"));
        assert!(new_inode() >= mark);
    }
}
