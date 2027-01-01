//! The service side of the requests a Tuna Desktop shell answers (ADR 0024):
//! the D-Bus objects, their rules and queues, and what goes on the wire.
//! Each shell draws its own dialogs. GLib and GIO only; never a toolkit or a
//! display connection (`.crate-boundaries.toml`).

use std::sync::OnceLock;

/// The shell's name before the lines the agents write to the journal.
static PROGRAM: OnceLock<&str> = OnceLock::new();

/// The shell that runs the agents, unless it is `tuna-shell-gtk`: their lines
/// in the journal begin with its name. The first call counts.
pub fn set_program(name: &'static str) {
    let _ = PROGRAM.set(name);
}

/// A line in the journal from the shell that runs the agents.
macro_rules! log {
    ($($line:tt)*) => {
        eprintln!(
            "{}: {}",
            crate::PROGRAM.get().unwrap_or(&"tuna-shell-gtk"),
            format_args!($($line)*)
        )
    };
}

pub mod account;
pub mod clipboard_consent;
pub mod keyring_exchange;
pub mod keyring_prompter;
pub mod location;
pub mod network_agent;
mod network_secrets;
pub mod polkit;
pub mod polkit_helper;
mod polkit_requests;
mod secret;
pub mod shortcut_consent;
mod watch;
pub mod window_list;
pub mod windows_consent;

pub use secret::Secret;
pub use watch::watch_name;

/// Held by the tests that run the default main context.
#[cfg(test)]
pub(crate) fn test_dispatch_guard() -> std::sync::MutexGuard<'static, ()> {
    static MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());
    MUTEX
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
