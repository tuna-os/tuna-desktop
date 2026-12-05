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
pub fn data_dirs(
    xdg_data_dirs: Option<&str>,
    xdg_data_home: Option<&str>,
    home: Option<&str>,
) -> Vec<(PathBuf, Origin)> {
    let mut dirs = Vec::new();
    let system = xdg_data_dirs
        .filter(|s| !s.is_empty())
        .unwrap_or("/usr/local/share:/usr/share");
    for dir in system.split(':').filter(|d| d.starts_with('/')) {
        dirs.push((Path::new(dir).join(SUBDIR), Origin::System));
    }
    let user = match xdg_data_home.filter(|d| d.starts_with('/')) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => home
            .filter(|h| h.starts_with('/'))
            .map(|h| Path::new(h).join(".local/share")),
    };
    if let Some(user) = user {
        dirs.push((user.join(SUBDIR), Origin::User));
    }
    dirs
}

/// The data dirs for this process's environment.
pub fn default_dirs() -> Vec<(PathBuf, Origin)> {
    let var = |k| std::env::var(k).ok();
    data_dirs(
        var("XDG_DATA_DIRS").as_deref(),
        var("XDG_DATA_HOME").as_deref(),
        var("HOME").as_deref(),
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
            match read(&path, *origin) {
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

fn read(path: &Path, origin: Origin) -> Result<Manifest, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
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
