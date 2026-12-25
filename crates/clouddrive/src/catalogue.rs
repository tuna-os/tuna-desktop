//! What a listing told about each item, kept in memory: what a mount of the
//! drive needs to list its folders without a download. [`crate::mount`] shows
//! it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::tree::RelPath;

/// 1 is the root's in a FUSE file system. Shared by all drives, so that a
/// drive opened again does not reuse a number.
static NEXT_INODE: AtomicU64 = AtomicU64::new(2);

/// A number that no item of the catalogue has or will have.
pub(crate) fn new_inode() -> u64 {
    NEXT_INODE.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogueKind {
    Folder,
    File,
}

/// One item of the remote.
#[derive(Debug, Clone, PartialEq, Eq)]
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

#[derive(Default)]
pub(crate) struct Catalogue(BTreeMap<RelPath, CatalogueEntry>);

impl Catalogue {
    /// Replaces the content with that of a listing. An item that is gone
    /// loses its number: one back at its path is new.
    pub fn update(&mut self, listed: BTreeMap<RelPath, Listed>) {
        let mut before = std::mem::take(&mut self.0);
        for (path, item) in listed {
            let inode = before
                .remove(&path)
                .filter(|old| old.kind == item.kind)
                .map_or_else(new_inode, |e| e.inode);
            let entry = CatalogueEntry {
                path: path.as_str().to_owned(),
                kind: item.kind,
                size: item.size,
                modified: item.modified,
                inode,
            };
            self.0.insert(path, entry);
        }
    }

    pub fn get(&self, path: &RelPath) -> Option<CatalogueEntry> {
        self.0.get(path).cloned()
    }

    /// The items directly in `folder` (`None` for the root), by name.
    pub fn children(&self, folder: Option<&RelPath>) -> Vec<(String, CatalogueEntry)> {
        let prefix = folder.map_or_else(String::new, |folder| format!("{}/", folder.as_str()));
        self.0
            .iter()
            .filter_map(|(path, entry)| {
                let name = path.as_str().strip_prefix(&prefix)?;
                (!name.contains('/')).then(|| (name.to_owned(), entry.clone()))
            })
            .collect()
    }

    /// Sorted by path, so a folder comes before what is in it.
    pub fn entries(&self) -> Vec<CatalogueEntry> {
        self.0.values().cloned().collect()
    }
}
