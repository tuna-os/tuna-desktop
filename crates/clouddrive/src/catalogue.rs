//! What a listing told about each item, and the inode numbers a mount gave
//! out: what a mount of the drive needs to list its folders without a
//! download. [`crate::mount`] shows it.
//!
//! A mounted drive keeps both in a private file beside its store, so that
//! they are there offline and after a restart. It is only a cache: one that
//! is missing, damaged or not this drive's is replaced, and costs no local
//! file. Nothing here logs: names are private.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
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

/// Raises the shared counter past what `saved` has, and past every number of
/// an earlier run whose file is lost or could not be saved: the time, with
/// room for a million numbers for each second of it.
fn raise_inodes(saved: u64) {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let time = now.map_or(0, |now| now.as_secs()).min(MAX_INODE >> 20) << 20;
    NEXT_INODE.fetch_max(saved.max(time), Ordering::Relaxed);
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
    /// Stays while each listing has the item, and is never given to another.
    pub inode: u64,
}

/// An item of a listing, before it has its number.
pub(crate) struct Listed {
    pub kind: CatalogueKind,
    pub size: Option<u64>,
    pub modified: Option<i64>,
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
struct Contents<S, I, N> {
    version: u32,
    identity: S,
    root: S,
    /// Above every number given out so far.
    next_inode: u64,
    items: I,
    numbers: N,
}

/// Where a catalogue is kept, and whose it is.
struct Kept {
    folder: PathBuf,
    name: OsString,
    identity: String,
    root: String,
}

#[derive(Default)]
pub(crate) struct Catalogue {
    entries: BTreeMap<RelPath, CatalogueEntry>,
    /// The numbers given out that `entries` does not tell.
    numbers: BTreeMap<RelPath, Numbered>,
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
        type Read = Contents<String, Vec<CatalogueEntry>, Vec<(RelPath, Numbered)>>;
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
        };
        let saved = serde_json::to_vec(&contents)
            .map_err(std::io::Error::from)
            .and_then(|bytes| store::replace(&kept.folder, &kept.name, &bytes));
        self.changed = saved.is_err();
    }

    /// Replaces the content with that of a listing. An item that is gone
    /// loses its number: one back at its path is new. `local` tells whether
    /// the drive has something at a path, which a mount then still shows,
    /// with the number it had.
    pub fn update(&mut self, listed: BTreeMap<RelPath, Listed>, local: impl Fn(&RelPath) -> bool) {
        let mut before = std::mem::take(&mut self.entries);
        let mut added = BTreeSet::new();
        let mut changed = false;
        for (path, item) in listed {
            let old = before.get(&path).filter(|old| old.kind == item.kind);
            let inode = old.map_or_else(new_inode, |old| old.inode);
            let entry = CatalogueEntry {
                path: path.as_str().to_owned(),
                kind: item.kind,
                size: item.size,
                modified: item.modified,
                inode,
            };
            changed |= before.remove(&path).as_ref() != Some(&entry);
            added.insert(path.clone());
            self.entries.insert(path, entry);
        }
        changed |= !before.is_empty();
        for (path, gone) in before {
            // Not one that was replaced by another kind of item.
            if !added.contains(&path) {
                let numbered = Numbered {
                    inode: gone.inode,
                    kind: gone.kind.into(),
                    listed: true,
                };
                self.numbers.entry(path).or_insert(numbered);
            }
        }
        let count = self.numbers.len();
        // The listing's new number takes the place of its old one.
        self.numbers
            .retain(|path, n| !(n.listed && added.contains(path)) && local(path));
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

    pub fn get(&self, path: &RelPath) -> Option<CatalogueEntry> {
        self.entries.get(path).cloned()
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
            };
            (RelPath::new(path).unwrap(), item)
        });
        let mut catalogue = Catalogue::default();
        catalogue.update(listed.into_iter().collect(), |_| false);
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
        };
        let path = RelPath::new("a").unwrap();
        catalogue.update([(path.clone(), item)].into(), |_| true);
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
