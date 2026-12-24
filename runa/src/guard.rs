//! What happens when Runa can't start: the GTK shell does.
//!
//! The compositor starts its shell again a few times and then leaves the session without one. A
//! computer without a Vulkan driver would end there, so Runa counts its starts in this session.
//! After [`TRIES`] of them it becomes `tuna-shell-gtk`, in the same process, as the compositor
//! only trusts the one it started.
//!
//! A session that is locked shows no top bar, so there a lock screen counts as well. Without that a
//! shell that came back while locked would stop again and again, until nothing could unlock.

use std::io;
use std::os::unix::process::{CommandExt, parent_id};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

/// Fewer than the six the compositor has (`RestartPolicy`), so that some are left for the GTK
/// shell.
const TRIES: u32 = 3;
/// How long the top bar, or the lock screen, may take to appear.
const PATIENCE: Duration = Duration::from_secs(20);
const SHELL: &str = "tuna-shell-gtk";

/// How often the threads are asked for a sign of life while the session is locked.
const ASK: Duration = Duration::from_secs(5);
/// How many of those may go unanswered.
const SILENT: u32 = 6;

static DRAWN: AtomicBool = AtomicBool::new(false);
static LOCKED: AtomicBool = AtomicBool::new(false);
static UNANSWERED: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

/// What has to run for the lock screen to work.
#[derive(Clone, Copy, Debug)]
pub enum Thread {
    /// Draws, and gets the keys.
    Surfaces,
    /// Talks to the compositor.
    Session,
}

/// Counts this start and returns, or becomes the GTK shell.
pub fn start() {
    let Some(file) = std::env::var_os("XDG_RUNTIME_DIR").map(|d| Path::new(&d).join("runa-tuna"))
    else {
        return;
    };
    // The compositor is the session.
    let session = parent_id();
    let before = starts(&std::fs::read_to_string(&file).unwrap_or_default(), session);
    if before >= TRIES && std::env::var_os("TUNA_CONTROL_SOCKET").is_some() {
        eprintln!("runa-tuna: stopped {before} times in this session; starting {SHELL}");
        eprintln!("runa-tuna: {SHELL} did not start: {}", other_shell());
        // Better than nothing: this may have been a passing problem.
    }
    if let Err(e) = std::fs::write(&file, format!("{session} {}", before + 1)) {
        eprintln!("runa-tuna: {}: {e}", file.display());
    }
    std::thread::spawn(|| {
        std::thread::sleep(PATIENCE);
        if !DRAWN.load(Ordering::Relaxed) {
            eprintln!("runa-tuna: neither the top bar nor a lock screen appeared in {PATIENCE:?}");
            std::process::exit(1);
        }
    });
}

/// The top bar or a lock screen is on the screen.
pub fn drawn() {
    DRAWN.store(true, Ordering::Relaxed);
}

pub fn has_drawn() -> bool {
    DRAWN.load(Ordering::Relaxed)
}

/// Whether the session is locked, for [`watch`].
pub fn locked(locked: bool) {
    LOCKED.store(locked, Ordering::Relaxed);
}

/// The answer to what [`watch`] asks.
pub fn alive(thread: Thread) {
    UNANSWERED[thread as usize].store(0, Ordering::Relaxed);
}

/// Ends this program when it hangs while the session is locked. Its last picture would stay up and
/// take a password that nobody reads, and the compositor only replaces a shell that has ended. The
/// session stays locked meanwhile. `ask` has both threads call [`alive`].
pub fn watch(ask: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(ASK);
            if let Some(thread) = silent(LOCKED.load(Ordering::Relaxed), &UNANSWERED) {
                eprintln!(
                    "runa-tuna: {thread:?} hangs while the session is locked; starting again"
                );
                std::process::exit(1);
            }
            ask();
        }
    });
}

/// Counts one more question, and says who has left too many without an answer.
fn silent(locked: bool, unanswered: &[AtomicU32; 2]) -> Option<Thread> {
    if !locked {
        unanswered
            .iter()
            .for_each(|n| n.store(0, Ordering::Relaxed));
        return None;
    }
    [Thread::Surfaces, Thread::Session]
        .into_iter()
        .find(|t| unanswered[*t as usize].fetch_add(1, Ordering::Relaxed) >= SILENT)
}

/// The top bar can't be shown, as when there is no Vulkan. Later that is about its monitor.
pub fn failed() {
    if !DRAWN.load(Ordering::Relaxed) {
        std::process::exit(1);
    }
}

/// How often this session has started Runa before, from what the file says.
fn starts(text: &str, session: u32) -> u32 {
    let mut words = text.split_whitespace().map(str::parse);
    match (words.next(), words.next()) {
        (Some(Ok(of)), Some(Ok(count))) if of == session => count,
        _ => 0,
    }
}

/// Only returns when it fails.
fn other_shell() -> io::Error {
    let Ok(this) = std::env::current_exe() else {
        return io::ErrorKind::NotFound.into();
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders = this.parent().map(Path::to_owned).into_iter();
    let Some(program) = find(folders.chain(std::env::split_paths(&path)), &this) else {
        return io::ErrorKind::NotFound.into();
    };
    Command::new(program)
        .args(std::env::args_os().skip(1))
        .exec()
}

/// The GTK shell. Runa can go by its name, as in `tuna-agent`, and would start itself forever.
fn find(mut folders: impl Iterator<Item = PathBuf>, this: &Path) -> Option<PathBuf> {
    folders.find_map(|folder| {
        let program = folder.join(SHELL);
        let real = program.canonicalize().ok()?;
        (real.is_file() && Some(real) != this.canonicalize().ok()).then_some(program)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_locked_shell_that_stays_silent_is_stuck() {
        let n = [AtomicU32::new(0), AtomicU32::new(0)];
        for _ in 0..3 * SILENT {
            assert!(silent(false, &n).is_none());
        }
        for _ in 0..3 * SILENT {
            assert!(silent(true, &n).is_none());
            n.iter().for_each(|n| n.store(0, Ordering::Relaxed));
        }
        // One of the two answers.
        for _ in 0..SILENT {
            assert!(silent(true, &n).is_none());
            n[0].store(0, Ordering::Relaxed);
        }
        assert!(matches!(silent(true, &n), Some(Thread::Session)));
    }

    #[test]
    fn runa_is_not_taken_for_the_gtk_shell() {
        let folder = tempfile::tempdir().unwrap();
        let [ours, theirs] = ["ours", "theirs"].map(|f| folder.path().join(f));
        std::fs::create_dir(&ours).unwrap();
        std::fs::create_dir(&theirs).unwrap();
        let this = folder.path().join("runa-tuna");
        std::fs::write(&this, "").unwrap();
        std::os::unix::fs::symlink(&this, ours.join(SHELL)).unwrap();
        let look = || find([ours.clone(), theirs.clone()].into_iter(), &this);
        assert_eq!(look(), None);
        std::fs::write(theirs.join(SHELL), "").unwrap();
        assert_eq!(look(), Some(theirs.join(SHELL)));
    }

    #[test]
    fn starts_count_for_one_session_only() {
        assert_eq!(starts("", 7), 0);
        assert_eq!(starts("7 2", 7), 2);
        assert_eq!(starts("8 2", 7), 0);
        assert_eq!(starts("7", 7), 0);
        assert_eq!(starts("7 x", 7), 0);
    }
}
