//! What Tab completes in Run a Command ([`crate::run_dialog`]). No GTK in
//! here.

use std::path::PathBuf;

use gio::glib;

/// The word Tab completes: everything after the last space
/// (`RunDialog` key handler).
pub fn completion_prefix(text: &str) -> &str {
    text.rsplit_once(' ').map_or(text, |(_, word)| word)
}

/// Command completion (`_getCommandCompletion`): the common prefix of
/// every name starting with `text` in `dirs`, minus `text`; `None` when
/// nothing matches.
pub fn command_completion(text: &str, dirs: &[PathBuf]) -> Option<String> {
    let mut common: Option<String> = None;
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.starts_with(text) {
                continue;
            }
            common = Some(match common {
                None => name.to_owned(),
                Some(prefix) => {
                    let shared = prefix
                        .char_indices()
                        .zip(name.chars())
                        .find(|((_, a), b)| a != b)
                        .map_or(prefix.len().min(name.len()), |((i, _), _)| i);
                    prefix[..shared].to_owned()
                }
            });
        }
    }
    common.map(|common| common.get(text.len()..).unwrap_or_default().to_owned())
}

/// Where command completion looks: `PATH`, then the home directory.
pub fn completion_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    dirs.push(glib::home_dir());
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_takes_the_last_word_and_the_common_prefix() {
        assert_eq!(completion_prefix("gedit /tmp/fo"), "/tmp/fo");
        assert_eq!(completion_prefix("xte"), "xte");
        let dir = tempfile::tempdir().unwrap();
        for name in ["tuna-alpha", "tuna-alps", "other"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let dirs = [dir.path().to_path_buf(), dir.path().join("missing")];
        assert_eq!(command_completion("tu", &dirs).as_deref(), Some("na-alp"));
        assert_eq!(command_completion("tuna-alph", &dirs).as_deref(), Some("a"));
        assert_eq!(command_completion("zzz", &dirs), None);
    }
}
