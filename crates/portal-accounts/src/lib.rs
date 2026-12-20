//! `org.tunaos.portal.Accounts` (phase 3 of docs/design/accounts-collab-
//! office.md, #1548): a session-bus portal that gives a Flatpak app the
//! person's identity, after consent, and never a token or a private key.
//!
//! The caller is identified from `/proc/<pid>/root/.flatpak-info` ([`caller`]);
//! the decisions live in [`core`]; [`service`] is the bus interface.
//! The binary serves the interface with [`host::HostBackend`], which keeps
//! grants in the permission store and queries `org.tunaos.Identity1`;
//! consent (shell dialog) and `SignIn` (browser launch) still fail closed:
//! an app without a grant is refused.
//! Follow-ups: the shell consent dialog, the Settings → Apps revocation
//! row, the browser OAuth device flow behind `SignIn`, and the Flatpak
//! test-app journey. No proof lane runs the binary yet.

pub mod caller;
pub mod core;
pub mod host;
pub mod service;

pub use service::{BUS_NAME, INTERFACE, OBJECT_PATH};
