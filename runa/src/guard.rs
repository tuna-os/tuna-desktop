//! What happens when Runa can't start: the GTK shell does.
//!
//! The compositor starts its shell again a few times and then leaves the session without one. A
//! computer without a Vulkan driver would end there, so Runa counts its starts in this session.
//! After [`TRIES`] of them it becomes `tuna-shell-gtk`, in the same process, as the compositor
//! only trusts the one it started.
//!
//! A session that is locked shows no top bar, so there a lock screen counts as well. Without that a
//! shell that came back while locked would stop again and again, until nothing could unlock.

use std::io::{self, Write};
use std::os::unix::process::{CommandExt, parent_id};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use gio::prelude::*;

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
/// The same while it isn't, when only the thread that would hear that it is has to answer. Each
/// question wakes three threads, so an idle desktop is asked less often: a minute passes either way.
const ASK_OPEN: Duration = Duration::from_secs(20);
const SILENT_OPEN: u32 = 2;

static DRAWN: AtomicBool = AtomicBool::new(false);
static LOCKED: AtomicBool = AtomicBool::new(false);
static UNANSWERED: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
/// The thread of [`watch`], which a lock must not leave asleep for [`ASK_OPEN`].
static WATCHER: OnceLock<std::thread::Thread> = OnceLock::new();

/// What has to run for the lock screen to work.
#[derive(Clone, Copy, Debug)]
pub enum Thread {
    /// Draws, and gets the keys.
    Surfaces,
    /// Talks to the compositor.
    Session,
}

/// Ends this program at once. The exit handlers of a graphics driver could wait for the thread that
/// hangs in it, and a core dump could hold a password.
fn end() -> ! {
    // SAFETY: it takes no pointers and does not return.
    unsafe { libc::_exit(1) }
}

/// Belongs to what the lock screen can't do without: when that ends, by a panic for one, so does
/// this program, and the compositor starts it again.
#[derive(Clone)]
pub struct Vital(pub &'static str);

impl Drop for Vital {
    fn drop(&mut self) {
        let _ = writeln!(
            std::io::stderr(),
            "runa-tuna: {} ended; starting again",
            self.0
        );
        end();
    }
}

/// Answers `--version` and `--help`, and turns away a second shell, before anything starts.
///
/// Typed in a terminal of a running session, a second shell got no control socket but still went
/// for the session's names, and the running one was restarted a minute later.
pub fn command_line() {
    if let Some(answer) = std::env::args().nth(1).and_then(|a| answer(&a)) {
        // Not `println!`, which panics when the reader has gone.
        let _ = writeln!(io::stdout(), "{answer}");
        std::process::exit(0);
    }
    // The compositor gives its own shell the socket, so a restart is never turned away.
    if std::env::var_os("TUNA_CONTROL_SOCKET").is_none() && a_shell_is_running() {
        let _ = writeln!(io::stderr(), "runa-tuna: this session already has a shell");
        std::process::exit(1);
    }
}

/// `--version`: the release, as the desktop's other programs say it.
fn version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

fn answer(arg: &str) -> Option<String> {
    match arg {
        "--version" | "-V" => Some(format!("runa-tuna {}", version())),
        "--help" | "-h" => Some(
            "Usage: runa-tuna [--version | --help]\n\n\
             Tuna Desktop's shell. The compositor starts it; see tuna-session."
                .to_owned(),
        ),
        _ => None,
    }
}

/// Whether someone on the session bus answers as the shell. No bus, or no answer: nobody.
fn a_shell_is_running() -> bool {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return false;
    };
    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&("org.gnome.Shell",).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    )
    .ok()
    .and_then(|reply| reply.child_value(0).get::<bool>())
    .unwrap_or(false)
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
            end();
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
    if LOCKED.swap(locked, Ordering::Relaxed) != locked
        && let Some(watcher) = WATCHER.get()
    {
        watcher.unpark();
    }
}

/// The answer to what [`watch`] asks.
pub fn alive(thread: Thread) {
    UNANSWERED[thread as usize].store(0, Ordering::Relaxed);
}

/// Ends this program when it hangs while the session is locked, or could not follow a lock. Its last
/// picture would stay up and take a password that nobody reads, and the compositor only replaces a
/// shell that has ended. The session stays locked meanwhile. `ask` has both threads call [`alive`];
/// the one that draws only does so while the lock screen can be shown.
pub fn watch(ask: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        let _ = WATCHER.set(std::thread::current());
        let (mut was, mut since) = (false, Instant::now());
        loop {
            let locked = LOCKED.load(Ordering::Relaxed);
            if locked != was {
                (was, since) = (locked, Instant::now());
                // What a locked session let pass is too much for an open one.
                if !locked {
                    UNANSWERED
                        .iter()
                        .for_each(|n| n.store(0, Ordering::Relaxed));
                }
            }
            let every = if locked { ASK } else { ASK_OPEN };
            let left = every.saturating_sub(since.elapsed());
            if !left.is_zero() {
                std::thread::park_timeout(left);
                continue;
            }
            since = Instant::now();
            if let Some(thread) = silent(locked, &UNANSWERED) {
                // Not `eprintln!`, which panics where nobody reads it.
                let mut err = std::io::stderr();
                let _ = writeln!(
                    err,
                    "runa-tuna: {thread:?} hangs or can't draw; starting again"
                );
                end();
            }
            ask();
        }
    });
}

/// Counts one more question, and says who has left too many without an answer.
fn silent(locked: bool, unanswered: &[AtomicU32; 2]) -> Option<Thread> {
    let most = if locked { SILENT } else { SILENT_OPEN };
    if !locked {
        unanswered[Thread::Surfaces as usize].store(0, Ordering::Relaxed);
    }
    [Thread::Surfaces, Thread::Session]
        .into_iter()
        .find(|t| unanswered[*t as usize].fetch_add(1, Ordering::Relaxed) >= most)
}

/// The top bar can't be shown, as when there is no Vulkan. Later that is about its monitor.
pub fn failed() {
    if !DRAWN.load(Ordering::Relaxed) {
        end();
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
    fn asking_about_the_program_does_not_start_it() {
        assert!(answer("--version").is_some_and(|v| v.starts_with("runa-tuna ")));
        assert!(answer("--help").is_some_and(|v| v.starts_with("Usage:")));
        assert!(answer("--startup-overview").is_none());
    }

    #[test]
    fn only_a_locked_shell_that_stays_silent_is_stuck() {
        let n = [AtomicU32::new(0), AtomicU32::new(0)];
        // Without a lock only the thread that would hear of one has to answer.
        for _ in 0..3 * SILENT_OPEN {
            assert!(silent(false, &n).is_none());
            n[1].store(0, Ordering::Relaxed);
        }
        for _ in 0..SILENT_OPEN {
            assert!(silent(false, &n).is_none());
        }
        assert!(matches!(silent(false, &n), Some(Thread::Session)));
        n.iter().for_each(|n| n.store(0, Ordering::Relaxed));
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
