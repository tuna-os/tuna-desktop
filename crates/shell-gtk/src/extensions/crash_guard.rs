//! Shell crash recovery for extensions (#1900).
//!
//! Extensions run out of process, so they cannot crash the shell
//! directly. A shell bug triggered by the data one of them sends (an
//! icon, a menu, an update sequence) still can, and a restarted shell
//! that launches the same extension crashes again.
//!
//! - **Breadcrumb.** While the shell applies or draws what an extension
//!   sent, and for [`WINDOW`] afterwards (GTK lays out and draws later,
//!   on the frame clock), the extension's id is in a small file under
//!   `$XDG_RUNTIME_DIR/tuna-shell/`. A shell that exits normally, or sits
//!   idle, leaves it empty.
//! - **Quarantine.** A shell the compositor restarted after a crash
//!   ([`RESTARTED_ENV`]) reads the breadcrumb its predecessor left and adds
//!   those ids to the session's quarantine file. Quarantined extensions are
//!   not launched until the user restarts them in Extensions, or the next
//!   login. A first start of the session discards both files.
//! - **Safe mode.** After repeated fast crashes the compositor starts the
//!   shell with [`SAFE_MODE_ENV`], and no extension is launched.
//!
//! Files are keyed by `WAYLAND_DISPLAY`, so a nested session never reads
//! the host session's. Writing them is best effort: without a runtime
//! dir there is no breadcrumb, and recovery falls back to safe mode.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Mirrors `tuna_compositor::supervise::SHELL_RESTARTED_ENV`.
pub const RESTARTED_ENV: &str = "TUNA_SHELL_RESTARTED";
/// Mirrors `tuna_compositor::supervise::SHELL_SAFE_MODE_ENV`.
pub const SAFE_MODE_ENV: &str = "TUNA_SHELL_SAFE_MODE";
/// How long an extension stays named after its last change was applied.
pub const WINDOW: Duration = Duration::from_millis(1500);
/// Bounds on what a breadcrumb or quarantine file may hold when read.
const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_IDS: usize = 256;

/// Where this session keeps its files, or `None` without a usable
/// `XDG_RUNTIME_DIR`.
pub fn session_dir(runtime_dir: Option<&Path>, display: Option<&str>) -> Option<PathBuf> {
    let runtime = runtime_dir.filter(|p| p.is_absolute())?;
    let display: String = display
        .unwrap_or("wayland-0")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    Some(
        runtime
            .join("tuna-shell")
            .join(format!("extensions-{display}")),
    )
}

/// The environment's answer to [`session_dir`].
pub fn default_session_dir() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let display = std::env::var("WAYLAND_DISPLAY").ok();
    session_dir(runtime.as_deref(), display.as_deref())
}

fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0")
}

/// What the compositor told this shell about its start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Start {
    pub restarted: bool,
    pub safe_mode: bool,
}

impl Start {
    pub fn from_env() -> Self {
        Self {
            restarted: flag(RESTARTED_ENV),
            safe_mode: flag(SAFE_MODE_ENV),
        }
    }
}

/// What a starting shell must hold back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recovery {
    pub safe_mode: bool,
    /// Every quarantined id this session.
    pub quarantined: BTreeSet<String>,
    /// The ids the crash that started this shell added: these get a notice.
    pub blamed: BTreeSet<String>,
}

fn breadcrumb_path(dir: &Path) -> PathBuf {
    dir.join("breadcrumb")
}

fn quarantine_path(dir: &Path) -> PathBuf {
    dir.join("quarantine")
}

fn read_ids(path: &Path) -> BTreeSet<String> {
    let Ok(file) = File::open(path) else {
        return BTreeSet::new();
    };
    let mut text = String::new();
    use std::io::Read;
    if file.take(MAX_FILE_BYTES).read_to_string(&mut text).is_err() {
        return BTreeSet::new();
    }
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && tuna_extension::manifest::valid_id(l))
        .take(MAX_IDS)
        .map(str::to_owned)
        .collect()
}

fn write_ids(path: &Path, ids: &BTreeSet<String>) -> std::io::Result<()> {
    let mut text = String::new();
    for id in ids {
        text.push_str(id);
        text.push('\n');
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, path)
}

fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Read and settle this session's files at shell start.
pub fn recover(dir: Option<&Path>, start: Start) -> Recovery {
    let mut recovery = Recovery {
        safe_mode: start.safe_mode,
        ..Recovery::default()
    };
    let Some(dir) = dir else {
        return recovery;
    };
    let breadcrumb = breadcrumb_path(dir);
    let quarantine = quarantine_path(dir);
    if !start.restarted {
        // A new session: nothing an earlier one left applies.
        let _ = std::fs::remove_file(&breadcrumb);
        let _ = std::fs::remove_file(&quarantine);
        return recovery;
    }
    let mut quarantined = read_ids(&quarantine);
    let left = read_ids(&breadcrumb);
    recovery.blamed = left.difference(&quarantined).cloned().collect();
    quarantined.extend(left);
    if !recovery.blamed.is_empty() && ensure_dir(dir).is_ok() {
        let _ = write_ids(&quarantine, &quarantined);
    }
    let _ = std::fs::remove_file(&breadcrumb);
    recovery.quarantined = quarantined;
    recovery
}

/// Take `id` out of this session's quarantine (Restart in Extensions).
pub fn release(dir: Option<&Path>, id: &str) {
    let Some(dir) = dir else { return };
    let path = quarantine_path(dir);
    let mut ids = read_ids(&path);
    if ids.remove(id) {
        let _ = write_ids(&path, &ids);
    }
}

/// The live breadcrumb: which extensions' data the shell is handling now.
#[derive(Debug)]
pub struct Breadcrumb {
    file: Option<File>,
    /// Id to the end of its window.
    live: std::collections::BTreeMap<String, Instant>,
}

impl Breadcrumb {
    /// Open (truncating) this session's breadcrumb file. Without a dir,
    /// or when it cannot be written, the breadcrumb records nothing.
    pub fn open(dir: Option<&Path>) -> Self {
        let file = dir.and_then(|dir| {
            ensure_dir(dir).ok()?;
            File::options()
                .write(true)
                .create(true)
                .truncate(true)
                .open(breadcrumb_path(dir))
                .ok()
        });
        Self {
            file,
            live: Default::default(),
        }
    }

    /// `id`'s data is being applied now. Returns whether the file changed.
    pub fn touch(&mut self, id: &str, now: Instant) -> bool {
        let added = self.live.insert(id.to_owned(), now + WINDOW).is_none();
        if added {
            self.flush();
        }
        added
    }

    /// Drop ids whose window has passed. Returns the next deadline, if
    /// any id is still live.
    pub fn expire(&mut self, now: Instant) -> Option<Instant> {
        let before = self.live.len();
        self.live.retain(|_, until| *until > now);
        if self.live.len() != before {
            self.flush();
        }
        self.live.values().min().copied()
    }


    fn flush(&mut self) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let mut text = String::new();
        for id in self.live.keys() {
            text.push_str(id);
            text.push('\n');
        }
        // In place: one short write, no rename, as this runs per change.
        let _ = file
            .set_len(0)
            .and_then(|()| file.seek(SeekFrom::Start(0)).map(|_| ()))
            .and_then(|()| file.write_all(text.as_bytes()))
            .and_then(|()| file.flush());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn session_dir_needs_an_absolute_runtime_dir_and_sanitises_the_display() {
        assert_eq!(session_dir(None, Some("wayland-1")), None);
        assert_eq!(session_dir(Some(Path::new("run")), Some("wayland-1")), None);
        assert_eq!(
            session_dir(Some(Path::new("/run/user/1")), Some("../tuna-9")),
            Some(PathBuf::from("/run/user/1/tuna-shell/extensions-.._tuna-9"))
        );
    }

    #[test]
    fn breadcrumb_names_ids_for_their_window_then_empties() {
        let dir = tempfile::tempdir().unwrap();
        let t0 = Instant::now();
        let mut b = Breadcrumb::open(Some(dir.path()));
        assert!(b.touch("org.a.One", t0));
        assert!(!b.touch("org.a.One", t0 + Duration::from_millis(10)));
        assert!(b.touch("org.b.Two", t0 + Duration::from_millis(500)));
        assert_eq!(
            read_ids(&breadcrumb_path(dir.path())),
            ids(&["org.a.One", "org.b.Two"])
        );
        // The first id's window ends; the second's is still open.
        let next = b.expire(t0 + WINDOW + Duration::from_millis(20));
        assert_eq!(next, Some(t0 + Duration::from_millis(500) + WINDOW));
        assert_eq!(read_ids(&breadcrumb_path(dir.path())), ids(&["org.b.Two"]));
        assert_eq!(b.expire(t0 + WINDOW * 2), None);
        assert!(read_ids(&breadcrumb_path(dir.path())).is_empty());
    }

    #[test]
    fn a_restarted_shell_quarantines_what_the_breadcrumb_named() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = Breadcrumb::open(Some(dir.path()));
        b.touch("org.a.Crashy", Instant::now());
        drop(b); // the shell dies with the id in the file
        let start = Start {
            restarted: true,
            safe_mode: false,
        };
        let r = recover(Some(dir.path()), start);
        assert_eq!(r.blamed, ids(&["org.a.Crashy"]));
        assert_eq!(r.quarantined, ids(&["org.a.Crashy"]));
        assert!(!breadcrumb_path(dir.path()).exists());
        // The next restart still holds it back, without blaming it again.
        let r = recover(Some(dir.path()), start);
        assert!(r.blamed.is_empty());
        assert_eq!(r.quarantined, ids(&["org.a.Crashy"]));
        // Restart in Extensions releases it.
        release(Some(dir.path()), "org.a.Crashy");
        assert!(recover(Some(dir.path()), start).quarantined.is_empty());
    }

    #[test]
    fn a_first_start_discards_an_earlier_sessions_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(breadcrumb_path(dir.path()), "org.a.Old\n").unwrap();
        std::fs::write(quarantine_path(dir.path()), "org.a.Older\n").unwrap();
        let r = recover(Some(dir.path()), Start::default());
        assert_eq!(r, Recovery::default());
        assert!(!breadcrumb_path(dir.path()).exists());
        assert!(!quarantine_path(dir.path()).exists());
    }

    #[test]
    fn junk_in_the_files_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            breadcrumb_path(dir.path()),
            "org.a.Good\n../../etc\n\nnot an id\n",
        )
        .unwrap();
        let r = recover(
            Some(dir.path()),
            Start {
                restarted: true,
                safe_mode: true,
            },
        );
        assert!(r.safe_mode);
        assert_eq!(r.quarantined, ids(&["org.a.Good"]));
    }

    #[test]
    fn without_a_dir_nothing_is_recorded_and_safe_mode_still_applies() {
        let mut b = Breadcrumb::open(None);
        assert!(b.touch("org.a.One", Instant::now()));
        let r = recover(
            None,
            Start {
                restarted: true,
                safe_mode: true,
            },
        );
        assert!(r.safe_mode && r.quarantined.is_empty());
    }
}
