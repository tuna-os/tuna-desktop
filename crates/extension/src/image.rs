//! Which file an extension's executable is, to tell when it was replaced.
//! The shell compares what it watches with this, and the stand-alone
//! broker what it launched ([`crate::link::FromShell::CheckExecutable`]).

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// One fingerprint per executable file. A single rename may cause several
/// file events; a notification alone is not evidence of a new image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    dev: u64,
    ino: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Image {
    /// The image at `path`, after symlinks. A file that is missing, not
    /// regular or not executable is none.
    pub fn read(path: &Path) -> Option<Self> {
        let m = fs::metadata(path).ok()?;
        (m.is_file() && m.mode() & 0o111 != 0).then(|| Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_an_executable_file_is_an_image_and_a_new_file_is_a_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("extension");
        assert_eq!(Image::read(&path), None, "missing");
        assert_eq!(Image::read(dir.path()), None, "a directory");
        fs::write(&path, "same").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(Image::read(&path), None, "not executable");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let first = Image::read(&path);
        assert!(first.is_some());
        assert_eq!(Image::read(&path), first);

        // The same content in another file, renamed over it.
        let staging = dir.path().join("staging");
        fs::write(&staging, "same").unwrap();
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o700)).unwrap();
        fs::rename(&staging, &path).unwrap();
        assert!(Image::read(&path).is_some());
        assert_ne!(Image::read(&path), first);
    }
}
