//! Finding installed extensions.
//!
//! Manifests live in `tuna/extensions/` under each XDG data dir:
//! `$XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`) for
//! extensions the image or a package installs, and `$XDG_DATA_HOME`
//! (default `~/.local/share`) for the user's own. When an id appears
//! more than once the system copy wins, earlier data dirs first, so a
//! user file cannot quietly replace an extension the user has already
//! granted; the shadowed copy is reported as a problem.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::manifest::{Manifest, MAX_MANIFEST_BYTES};

/// Subdirectory of a data dir that holds manifests.
pub const SUBDIR: &str = "tuna/extensions";

/// Where a manifest came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    System,
    User,
}

/// One installed extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub manifest: Manifest,
    pub path: PathBuf,
    pub origin: Origin,
}

/// Everything found, by id, plus files that were refused and why.
#[derive(Debug, Default, Clone)]
pub struct Found {
    pub extensions: BTreeMap<String, Installed>,
    pub problems: Vec<(PathBuf, String)>,
}

/// The data dirs to search, system first, from the XDG variables.
///
/// Trust follows the directory, not the variable that named it (#1658):
/// an `$XDG_DATA_DIRS` entry under the user's home or under
/// `$XDG_DATA_HOME` (the home Flatpak export directory is first on an
/// installed session) is `Origin::User`, and every user directory is
/// searched after all system ones, so a user file never shadows a system
/// extension and `disable-user-extensions` covers it.
pub fn data_dirs(
    xdg_data_dirs: Option<&str>,
    xdg_data_home: Option<&str>,
    home: Option<&str>,
) -> Vec<(PathBuf, Origin)> {
    let user = match xdg_data_home.filter(|d| d.starts_with('/')) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => home
            .filter(|h| h.starts_with('/'))
            .map(|h| Path::new(h).join(".local/share")),
    };
    let home = home.filter(|h| h.starts_with('/')).map(Path::new);
    let system = xdg_data_dirs
        .filter(|s| !s.is_empty())
        .unwrap_or("/usr/local/share:/usr/share");
    let mut system_dirs = Vec::new();
    let mut demoted = Vec::new();
    for dir in system.split(':').filter(|d| d.starts_with('/')) {
        let dir = Path::new(dir);
        let own = home.is_some_and(|h| dir.starts_with(h))
            || user.as_deref().is_some_and(|u| dir.starts_with(u));
        if own {
            demoted.push((dir.join(SUBDIR), Origin::User));
        } else {
            system_dirs.push((dir.join(SUBDIR), Origin::System));
        }
    }
    let mut dirs = system_dirs;
    dirs.extend(demoted);
    if let Some(user) = user {
        let dir = (user.join(SUBDIR), Origin::User);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// A system directory is trusted only when root owns it and neither the
/// group nor others can write to it. A directory that does not exist
/// yields nothing, so it passes.
fn root_owned_and_closed(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match fs::metadata(dir) {
        Ok(m) => m.uid() == 0 && m.mode() & 0o022 == 0,
        Err(_) => true,
    }
}

/// Mark every system directory `is_trusted` rejects as a user directory,
/// and keep user directories after the system ones.
pub fn demote_untrusted(
    dirs: Vec<(PathBuf, Origin)>,
    is_trusted: impl Fn(&Path) -> bool,
) -> Vec<(PathBuf, Origin)> {
    let (mut system, user): (Vec<_>, Vec<_>) = dirs
        .into_iter()
        .map(|(dir, origin)| {
            let origin = if origin == Origin::System && !is_trusted(&dir) {
                Origin::User
            } else {
                origin
            };
            (dir, origin)
        })
        .partition(|(_, origin)| *origin == Origin::System);
    system.extend(user);
    system
}

/// The data dirs for this process's environment.
pub fn default_dirs() -> Vec<(PathBuf, Origin)> {
    let var = |k| std::env::var(k).ok();
    demote_untrusted(
        data_dirs(
            var("XDG_DATA_DIRS").as_deref(),
            var("XDG_DATA_HOME").as_deref(),
            var("HOME").as_deref(),
        ),
        root_owned_and_closed,
    )
}

/// Read every `*.toml` manifest in `dirs`.
pub fn discover(dirs: &[(PathBuf, Origin)]) -> Found {
    let mut found = Found::default();
    for (dir, origin) in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "toml"))
            .collect();
        paths.sort();
        for path in paths {
            match read_manifest(&path, *origin) {
                Ok(manifest) => {
                    if let Some(existing) = found.extensions.get(&manifest.id) {
                        found
                            .problems
                            .push((path, format!("shadowed by {}", existing.path.display())));
                        continue;
                    }
                    found.extensions.insert(
                        manifest.id.clone(),
                        Installed {
                            manifest,
                            path,
                            origin: *origin,
                        },
                    );
                }
                Err(why) => found.problems.push((path, why)),
            }
        }
    }
    found
}

/// Read and validate one manifest with the same limits as discovery.
pub fn read_manifest(path: &Path, origin: Origin) -> Result<Manifest, String> {
    use rustix::fs::{open, Mode, OFlags};

    // A watched, user-writable directory must not block the shell if a
    // file named *.toml is a FIFO instead of a manifest.
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| e.to_string())?;
    let file = fs::File::from(fd);
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a regular manifest file".into());
    }
    let mut text = String::new();
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(format!("larger than {MAX_MANIFEST_BYTES} bytes"));
    }
    Manifest::parse(&text, path, origin == Origin::System)
}

/// The ids enabled after migrating GNOME Shell's `enabled-extensions`:
/// each installed extension that lists one of `gnome_enabled` in its
/// `gnome-uuid`.
pub fn migrate_gnome_enabled(found: &Found, gnome_enabled: &[String]) -> Vec<String> {
    found
        .extensions
        .values()
        .filter(|e| {
            e.manifest
                .gnome_uuids
                .iter()
                .any(|u| gnome_enabled.contains(u))
        })
        .map(|e| e.manifest.id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, id: &str, extra: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(format!("{id}.toml"));
        fs::write(
            &path,
            format!("id = \"{id}\"\nname = \"N\"\nexec = \"/bin/true\"\napi = 1\n{extra}"),
        )
        .unwrap();
        path
    }

    #[test]
    fn discovery_refuses_a_fifo_and_still_loads_regular_manifests() {
        use rustix::fs::{mkfifoat, Mode, CWD};

        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("org.example.Pipe.toml");
        mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
        write(dir.path(), "org.example.Regular", "");
        let found = discover(&[(dir.path().to_owned(), Origin::User)]);
        assert_eq!(
            found.problems,
            vec![(fifo, "not a regular manifest file".into())]
        );
        assert!(found.extensions.contains_key("org.example.Regular"));
    }

    #[test]
    fn a_home_entry_in_xdg_data_dirs_is_a_user_directory() {
        // The installed session's order: the home Flatpak exports first.
        let dirs = data_dirs(
            Some("/home/u/.local/share/flatpak/exports/share:/var/lib/flatpak/exports/share:/usr/share"),
            None,
            Some("/home/u"),
        );
        let origins: Vec<_> = dirs
            .iter()
            .map(|(d, o)| (d.to_str().unwrap().to_owned(), *o))
            .collect();
        assert_eq!(
            origins,
            vec![
                (
                    "/var/lib/flatpak/exports/share/tuna/extensions".into(),
                    Origin::System
                ),
                ("/usr/share/tuna/extensions".into(), Origin::System),
                (
                    "/home/u/.local/share/flatpak/exports/share/tuna/extensions".into(),
                    Origin::User
                ),
                ("/home/u/.local/share/tuna/extensions".into(), Origin::User),
            ],
            "system first, then every directory the user can write"
        );
        // $XDG_DATA_HOME outside $HOME counts too.
        let dirs = data_dirs(Some("/srv/mine/share:/usr/share"), Some("/srv/mine"), None);
        assert_eq!(
            dirs[0],
            ("/usr/share/tuna/extensions".into(), Origin::System)
        );
        assert_eq!(
            dirs[1],
            ("/srv/mine/share/tuna/extensions".into(), Origin::User)
        );
        assert_eq!(dirs.len(), 3, "{dirs:?}");
    }

    #[test]
    fn a_home_copy_never_shadows_the_system_one() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home/u");
        let exports = home.join(".local/share/flatpak/exports/share");
        let system = root.path().join("usr/share");
        let home_s = home.to_str().unwrap();
        let var = format!("{}:{}", exports.display(), system.display());
        write(&exports.join(SUBDIR), "org.t.X", "description = \"home\"\n");
        write(&system.join(SUBDIR), "org.t.X", "description = \"image\"\n");
        let found = discover(&data_dirs(Some(&var), None, Some(home_s)));
        let x = &found.extensions["org.t.X"];
        assert_eq!(x.origin, Origin::System);
        assert_eq!(x.manifest.description, "image");
        assert!(
            found
                .problems
                .iter()
                .any(|(p, why)| p.starts_with(&exports) && why.starts_with("shadowed")),
            "the home copy is the shadowed one: {:?}",
            found.problems
        );
        // Alone, the home copy is found as a user extension.
        let var = exports.to_str().unwrap().to_owned();
        let found = discover(&data_dirs(Some(&var), None, Some(home_s)));
        assert_eq!(found.extensions["org.t.X"].origin, Origin::User);
    }

    #[test]
    fn a_system_directory_the_user_can_write_is_demoted() {
        let dirs = vec![
            (PathBuf::from("/usr/share/tuna/extensions"), Origin::System),
            (PathBuf::from("/opt/open/tuna/extensions"), Origin::System),
            (
                PathBuf::from("/home/u/.local/share/tuna/extensions"),
                Origin::User,
            ),
        ];
        let out = demote_untrusted(dirs, |d| d.starts_with("/usr"));
        assert_eq!(out[0].1, Origin::System);
        assert_eq!(
            out[1],
            (PathBuf::from("/opt/open/tuna/extensions"), Origin::User)
        );
        assert_eq!(out[2].1, Origin::User);
        // The real check: a directory this test's user owns is not root's.
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            root_owned_and_closed(dir.path()),
            rustix::process::getuid().is_root()
        );
        assert!(root_owned_and_closed(Path::new("/nonexistent/tuna")));
    }

    #[test]
    fn data_dirs_follow_xdg() {
        let dirs = data_dirs(Some("/a:/b:relative"), None, Some("/home/u"));
        assert_eq!(
            dirs,
            vec![
                (PathBuf::from("/a/tuna/extensions"), Origin::System),
                (PathBuf::from("/b/tuna/extensions"), Origin::System),
                (
                    PathBuf::from("/home/u/.local/share/tuna/extensions"),
                    Origin::User
                ),
            ]
        );
        let dirs = data_dirs(None, Some("/x"), None);
        assert_eq!(dirs[0].0, PathBuf::from("/usr/local/share/tuna/extensions"));
        assert_eq!(dirs.last().unwrap().0, PathBuf::from("/x/tuna/extensions"));
        assert_eq!(data_dirs(Some(""), None, None).len(), 2, "no relative HOME");
    }

    #[test]
    fn system_copy_wins_and_bad_files_are_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let sys = tmp.path().join("sys");
        let user = tmp.path().join("user");
        write(&sys, "org.example.A", "");
        write(&user, "org.example.A", "description = \"impostor\"\n");
        write(&user, "org.example.B", "");
        fs::write(user.join("org.example.C.toml"), "not toml [").unwrap();
        fs::write(user.join("README"), "ignored").unwrap();
        let found = discover(&[(sys.clone(), Origin::System), (user.clone(), Origin::User)]);
        assert_eq!(found.extensions.len(), 2);
        assert_eq!(found.extensions["org.example.A"].origin, Origin::System);
        assert_eq!(found.extensions["org.example.B"].origin, Origin::User);
        assert_eq!(found.problems.len(), 2, "{:?}", found.problems);
    }

    #[test]
    fn oversized_manifest_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let pad = format!(
            "description = \"{}\"\n",
            "x".repeat(MAX_MANIFEST_BYTES as usize)
        );
        write(tmp.path(), "org.example.Big", &pad);
        let found = discover(&[(tmp.path().to_path_buf(), Origin::User)]);
        assert!(found.extensions.is_empty());
        assert!(found.problems[0].1.contains("larger"));
    }

    #[test]
    fn gnome_enabled_list_migrates_by_uuid() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "org.example.Ts", "gnome-uuid = [\"ts@x\"]\n");
        write(tmp.path(), "org.example.Gs", "gnome-uuid = [\"gs@x\"]\n");
        let found = discover(&[(tmp.path().to_path_buf(), Origin::System)]);
        assert_eq!(
            migrate_gnome_enabled(&found, &["ts@x".into(), "other@y".into()]),
            vec!["org.example.Ts".to_string()]
        );
    }
}
