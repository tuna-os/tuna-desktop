//! Reading and writing the file. Neither follows anything the list says.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use tuna_transfer_list::MAX_BYTES;

/// `O_NONBLOCK`: opening a pipe that nobody writes to must not wait.
const NONBLOCK: i32 = 0o4000;

/// The file's bytes, at most one more than a list may have.
pub fn load(path: &Path) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("this is not a file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Writes the list so that only its owner can read it, from the first byte.
/// Returns whether the file system keeps it so; many USB sticks do not.
pub fn save(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::other("there is no folder to save in"))?;
    // Made with mode 0600, under a name that no one else has.
    let mut file = tempfile::Builder::new()
        .prefix(".transfer-list-")
        .tempfile_in(folder)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    let saved = file.persist(path)?;
    // The stick may be pulled out next. Not every file system can do this.
    let _ = File::open(folder).and_then(|folder| folder.sync_all());
    Ok(saved.metadata()?.mode() & 0o077 == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_saved_list_is_readable_only_by_its_owner() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("list.json");
        // Also where a file that others can read was there before.
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(save(&path, b"new").unwrap());
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(load(&path).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_link_is_replaced_and_not_written_through() {
        let folder = tempfile::tempdir().unwrap();
        let (target, link) = (folder.path().join("target"), folder.path().join("link"));
        std::fs::write(&target, "kept").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        save(&link, b"list").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"kept");
        assert_eq!(std::fs::read(&link).unwrap(), b"list");
    }

    #[test]
    fn only_a_file_is_read_and_no_more_than_a_list_may_have() {
        let folder = tempfile::tempdir().unwrap();
        assert!(load(folder.path()).is_err());
        assert!(load(Path::new("/dev/zero")).is_err());
        let large = folder.path().join("large");
        std::fs::write(&large, vec![b' '; MAX_BYTES * 2]).unwrap();
        assert_eq!(load(&large).unwrap().len(), MAX_BYTES + 1);
    }
}
