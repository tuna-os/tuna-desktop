//! What happens when Runa can't start: the GTK shell does.
//!
//! The compositor starts its shell again a few times and then leaves the session without one. A
//! computer without a Vulkan driver would end there, so Runa counts its starts in this session.
//! After [`TRIES`] of them it becomes `tuna-shell-gtk`, in the same process, as the compositor
//! only trusts the one it started.

use std::io;
use std::os::unix::process::{CommandExt, parent_id};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Fewer than the six the compositor has (`RestartPolicy`), so that some are left for the GTK
/// shell.
const TRIES: u32 = 3;
/// How long the top bar may take to appear.
const PATIENCE: Duration = Duration::from_secs(20);
const SHELL: &str = "tuna-shell-gtk";

static DRAWN: AtomicBool = AtomicBool::new(false);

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
            eprintln!("runa-tuna: the top bar did not appear in {PATIENCE:?}");
            std::process::exit(1);
        }
    });
}

/// The top bar is on the screen.
pub fn drawn() {
    DRAWN.store(true, Ordering::Relaxed);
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
    let beside = std::env::current_exe().ok();
    let beside: Option<PathBuf> = beside.map(|exe| exe.with_file_name(SHELL));
    let program = beside
        .filter(|path| path.is_file())
        .unwrap_or_else(|| SHELL.into());
    Command::new(program)
        .args(std::env::args_os().skip(1))
        .exec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_count_for_one_session_only() {
        assert_eq!(starts("", 7), 0);
        assert_eq!(starts("7 2", 7), 2);
        assert_eq!(starts("8 2", 7), 0);
        assert_eq!(starts("7", 7), 0);
        assert_eq!(starts("7 x", 7), 0);
    }
}
