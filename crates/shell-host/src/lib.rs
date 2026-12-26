//! Toolkit-free shell cores and `tuna-ibus-bridge` (ADR 0004, ADR 0006).
//!
//! `tuna-shell-gtk` is the only shell; this crate provides the shared
//! toolkit-free modules it reuses alongside the `tuna-ibus-bridge`
//! binary:
//!
//! - [`model`] — plain shell-side view state (no dependency on any other
//!   workspace crate).
//! - [`control`] — shell-side control-protocol client (Hello, snapshot,
//!   ordered changes with gap resnapshot, token activation commands).
//! - [`apps`], [`favorites`], [`fuzzy`], [`search`] — desktop entries,
//!   pinned favorites, and fuzzy app matching.
//! - [`intake`], [`gtk_notifications`], [`notification_policy`],
//!   [`notifications`] — notification daemons, store, and policy.
//! - [`lockdown`], [`settings`], [`watcher`], [`xdg`] — portal/D-Bus
//!   bridges, GNOME settings helpers, StatusNotifier watcher, and XDG paths.
//!
//! Stability: internal. This crate is not published and makes no SemVer
//! promise; see `docs/api-stability.md` in the repository.

/// Writes a complete, newline-terminated stderr record with one `write_all`
/// (see `tuna_compositor::stderr_record`).
#[doc(hidden)]
pub fn stderr_record(record: &str) -> std::io::Result<()> {
    std::io::Write::write_all(&mut std::io::stderr().lock(), record.as_bytes())
}

/// Shadows `std::eprintln!` here and in importing binaries: format one String
/// including the newline, then write it whole. Ignore closed-stderr errors.
#[macro_export]
macro_rules! eprintln {
    () => {
        $crate::eprintln!("")
    };
    ($($arg:tt)*) => {{
        let record = ::std::format!("{}\n", ::std::format_args!($($arg)*));
        let _ = $crate::stderr_record(&record);
    }};
}

pub mod app_scope;
pub mod apps;
pub mod body_markup;
pub mod control;
pub mod error;

pub use error::ShellHostError;
pub mod favorites;
pub mod fuzzy;
pub mod gtk_notifications;
pub mod intake;
pub mod lockdown;
pub mod model;
pub mod notification_image;
pub mod notification_policy;
pub mod notifications;
pub mod search;
pub mod settings;
pub mod share_prompt;
pub mod watcher;
pub mod xdg;
