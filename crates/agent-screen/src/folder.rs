//! Which folder a user may share with a screen.

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::Options;

/// Where programs keep sockets and the system keeps itself.
const SYSTEM: &[&str] = &[
    "/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/proc", "/root", "/run", "/sbin", "/sys",
    "/usr",
];

/// The real path of `folder`, or why it is not shared: one that holds the
/// home, or a hidden folder of the home (`.ssh`, `.config`, `.local`), would
/// share the user's secrets, and `/run` the buses.
pub fn check(folder: &Path, options: &Options) -> io::Result<PathBuf> {
    let refuse = |why: &str| Err(io::Error::other(format!("{}: {why}", folder.display())));
    let path = folder
        .canonicalize()
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", folder.display())))?;
    if !path.is_dir() {
        return refuse("not a folder");
    }
    let home = options.user_home.canonicalize()?;
    if home.starts_with(&path) {
        return refuse("it holds your home folder");
    }
    if let Ok(inside) = path.strip_prefix(&home) {
        if let Some(Component::Normal(first)) = inside.components().next() {
            if first.as_encoded_bytes().starts_with(b".") {
                return refuse("hidden folders of your home hold settings and secrets");
            }
        }
    } else if SYSTEM.iter().any(|dir| path.starts_with(dir)) {
        return refuse("it belongs to the system");
    }
    if let Ok(root) = options.root.canonicalize() {
        if root.starts_with(&path) || path.starts_with(&root) {
            return refuse("agent screens are kept there");
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_a_plain_folder_is_shared() {
        let base = tempfile::tempdir().unwrap();
        let base = base.path().canonicalize().unwrap();
        let home = base.join("home/u");
        for dir in ["Work/.git", ".ssh", ".cache/screens/a"] {
            fs::create_dir_all(home.join(dir)).unwrap();
        }
        fs::write(home.join("file"), "").unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("Work/keys")).unwrap();
        let options = Options {
            root: home.join(".cache/screens"),
            user_home: home.clone(),
            shared: None,
            bwrap: PathBuf::new(),
        };
        let shared = |path: &Path| check(path, &options);

        assert_eq!(shared(&home.join("Work")).unwrap(), home.join("Work"));
        assert_eq!(
            shared(&home.join("Work/.git")).unwrap(),
            home.join("Work/.git")
        );
        for refused in [
            Path::new("/"),
            &base,
            &home,
            &home.join("Work/.."),
            &home.join(".ssh"),
            &home.join("Work/keys"),
            &home.join(".cache/screens/a"),
            &home.join("file"),
            &home.join("absent"),
            Path::new("/usr/share"),
            Path::new("/etc"),
            Path::new("/proc/self/root"),
        ] {
            assert!(shared(refused).is_err(), "{}", refused.display());
        }
    }
}
