//! Crash to agent (#1913, `docs/default-agent.md`): while
//! `org.tuna.shell default-agent` names an agent, follow
//! systemd-coredump's journal entries for the person's processes and offer
//! each new crash, in a notification, to that agent for diagnosis.
//!
//! The GIO plumbing (GSettings, the follower, org.freedesktop.Notifications)
//! is in `main.rs`; the decisions it acts on are here and unit-tested.

pub mod brief;
pub mod journal;
pub mod limiter;
pub mod service;

/// Release version stamped at build time: `TUNA_VERSION` (a `vX.Y.Z`
/// tag), else the crate version.
pub fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}
