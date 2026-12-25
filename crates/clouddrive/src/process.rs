//! The folders of the `tuna-clouddrive` process: which they are, and the checks
//! of its state folder. No error here names a path.

use std::ffi::OsString;
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rustix::fs::OFlags;

/// Below the state home of the user.
const STATE_FOLDER: &str = "tuna-clouddrive";

/// Where the process works. All are absolute.
#[derive(Debug, PartialEq, Eq)]
pub struct Folders {
    /// The drives are here.
    pub home: PathBuf,
    /// For [`prepare_state`].
    pub state: PathBuf,
    /// Has the content folders of the drives that are mounted.
    pub data: PathBuf,
}

impl Folders {
    /// Those that the environment gives, by `variable`. `None` if `HOME` is not
    /// an absolute path. A relative `XDG_STATE_HOME` does not count, as the XDG
    /// base directory specification says.
    pub fn from_environment(variable: impl Fn(&str) -> Option<OsString>) -> Option<Self> {
        let absolute = |name| {
            let path = PathBuf::from(variable(name)?);
            path.is_absolute().then_some(path)
        };
        let home = absolute("HOME")?;
        let state_home = absolute("XDG_STATE_HOME").unwrap_or_else(|| home.join(".local/state"));
        let data_home = absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        Some(Self {
            home,
            state: state_home.join(STATE_FOLDER),
            data: data_home.join(STATE_FOLDER),
        })
    }
}

/// Makes the state folder and its missing parents, for this user only. One that
/// exists must be a real folder of this user, and loses the permissions that
/// others have.
pub fn prepare_state(state: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(state)?;
    // What is checked is what is changed. Fails for a symlink.
    let folder = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::DIRECTORY).bits() as i32)
        .open(state)?;
    make_private(&folder, rustix::process::geteuid().as_raw())
}

fn make_private(folder: &File, user: u32) -> io::Result<()> {
    let found = folder.metadata()?;
    if found.uid() != user {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if found.mode() & 0o077 != 0 {
        folder.set_permissions(Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn folders(home: Option<&str>, state_home: Option<&str>) -> Option<Folders> {
        Folders::from_environment(|name| match name {
            "HOME" => home.map(OsString::from),
            "XDG_STATE_HOME" => state_home.map(OsString::from),
            "XDG_DATA_HOME" => None,
            _ => panic!("{name}"),
        })
    }

    fn mode(path: &Path) -> u32 {
        path.symlink_metadata().unwrap().mode() & 0o7777
    }

    #[test]
    fn the_folders_of_the_process_come_from_absolute_paths_only() {
        let expected = |state: &str| {
            Some(Folders {
                home: "/home/a".into(),
                state: state.into(),
                data: "/home/a/.local/share/tuna-clouddrive".into(),
            })
        };
        let usual = "/home/a/.local/state/tuna-clouddrive";
        assert_eq!(folders(Some("/home/a"), None), expected(usual));
        assert_eq!(folders(Some("/home/a"), Some("")), expected(usual));
        assert_eq!(folders(Some("/home/a"), Some("state")), expected(usual));
        assert_eq!(
            folders(Some("/home/a"), Some("/state")),
            expected("/state/tuna-clouddrive")
        );
        for home in [None, Some(""), Some("home/a")] {
            assert_eq!(folders(home, Some("/state")), None, "{home:?}");
        }
    }

    #[test]
    fn a_new_state_folder_and_its_parents_are_private() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("local/state/tuna-clouddrive");
        prepare_state(&state).unwrap();
        for made in ["local", "local/state", "local/state/tuna-clouddrive"] {
            assert_eq!(mode(&dir.path().join(made)), 0o700, "{made}");
        }
        std::fs::write(state.join("folders.json"), "kept").unwrap();
        prepare_state(&state).unwrap();
        assert!(state.join("folders.json").exists());
    }

    #[test]
    fn the_permissions_of_a_wide_state_folder_are_narrowed() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("state");
        let state = parent.join("tuna-clouddrive");
        std::fs::create_dir_all(&state).unwrap();
        for wide in [0o755, 0o770, 0o701] {
            for folder in [&parent, &state] {
                std::fs::set_permissions(folder, Permissions::from_mode(wide)).unwrap();
            }
            prepare_state(&state).unwrap();
            assert_eq!(mode(&state), 0o700, "{wide:o}");
            assert_eq!(mode(&parent), wide, "others use it too");
        }
    }

    #[test]
    fn a_state_folder_that_is_a_symlink_or_a_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (state, target) = (dir.path().join("state"), dir.path().join("target"));
        // Without a target, and with one.
        symlink(&target, &state).unwrap();
        assert!(prepare_state(&state).is_err());
        assert!(!target.exists());
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, Permissions::from_mode(0o755)).unwrap();
        assert!(prepare_state(&state).is_err());
        assert_eq!(mode(&target), 0o755);

        std::fs::remove_file(&state).unwrap();
        std::fs::write(&state, "").unwrap();
        assert!(prepare_state(&state).is_err());
    }

    #[test]
    fn a_state_folder_of_another_user_is_refused_and_not_changed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), Permissions::from_mode(0o755)).unwrap();
        let folder = File::open(dir.path()).unwrap();
        let owner = folder.metadata().unwrap().uid();
        assert!(make_private(&folder, owner + 1).is_err());
        assert_eq!(mode(dir.path()), 0o755);
        make_private(&folder, owner).unwrap();
        assert_eq!(mode(dir.path()), 0o700);
    }
}
