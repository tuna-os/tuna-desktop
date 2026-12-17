//! Session-local filesystem and wire conventions shared by the shell and CLI.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::{fs::MetadataExt, net::UnixStream};
use std::path::{Path, PathBuf};

use rustix::fs::{self, Mode, OFlags};

pub(super) const SUBDIR: &str = "tuna-extension-dev";
pub(super) const TOKEN_HEX_LEN: usize = 16;
pub(super) const REQUEST_EXT: &str = "request";
pub(super) const SOCKET_EXT: &str = "sock";
pub(super) const ACCEPTED: u8 = b'+';
pub(super) const REFUSED: u8 = b'-';
pub(super) const MAX_REFUSAL_BYTES: usize = 1024;

const OPEN_DIR: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) fn directory() -> io::Result<(PathBuf, File)> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set"))?;
    let dir = open_directory(&runtime, true)?;
    Ok((runtime.components().collect::<PathBuf>().join(SUBDIR), dir))
}

pub(super) fn open_directory(runtime: &Path, create: bool) -> io::Result<File> {
    if !runtime.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "XDG_RUNTIME_DIR must be absolute",
        ));
    }
    // Strip trailing '/' or '/.' without following a final symlink.
    let runtime: PathBuf = runtime.components().collect();
    let parent = fs::open(&runtime, OPEN_DIR, Mode::empty())
        .map(File::from)
        .map_err(|err| directory_error(&runtime, err))?;
    check_owner(&parent, &runtime)?;
    let path = runtime.join(SUBDIR);
    if create {
        match fs::mkdirat(&parent, SUBDIR, Mode::from_bits_truncate(0o700)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(err) => return Err(directory_error(&path, err)),
        }
    }
    let dir = fs::openat(&parent, SUBDIR, OPEN_DIR, Mode::empty())
        .map(File::from)
        .map_err(|err| directory_error(&path, err))?;
    check_owner(&dir, &path)?;
    Ok(dir)
}

fn directory_error(path: &Path, err: rustix::io::Errno) -> io::Error {
    let err = io::Error::from(err);
    io::Error::new(err.kind(), format!("{}: {err}", path.display()))
}

fn check_owner(dir: &File, path: &Path) -> io::Result<()> {
    let meta = dir.metadata()?;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o7777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} must be owned by this user with mode 0700",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Keep `dir` open while using this path. It pins operations to the checked
/// directory even if an ancestor is renamed, and keeps Unix socket names short.
pub(super) fn pinned_path(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

pub(super) fn check_peer(stream: &UnixStream) -> io::Result<()> {
    if rustix::net::sockopt::socket_peercred(stream)?.uid != rustix::process::geteuid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "development socket peer is not this user",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;

    #[test]
    fn development_directory_requires_two_private_real_directories() {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        let child = root.join(SUBDIR);
        let set_mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        set_mode(root, 0o755);
        assert_eq!(
            open_directory(root, true).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(!child.exists());
        set_mode(root, 0o700);
        let private = open_directory(root, true).unwrap();
        assert_eq!(private.metadata().unwrap().mode() & 0o777, 0o700);
        set_mode(&child, 0o770);
        assert_eq!(
            open_directory(root, true).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        std::fs::remove_dir(&child).unwrap();
        symlink(root, &child).unwrap();
        assert!(open_directory(root, true).is_err());
        std::fs::remove_file(&child).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let link = elsewhere.path().join("runtime");
        symlink(root, &link).unwrap();
        assert!(open_directory(&link.join("."), true).is_err());
        assert!(!child.exists());
        assert_eq!(
            open_directory(Path::new("relative"), true)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
