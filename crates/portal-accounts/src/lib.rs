//! `org.tunaos.portal.Accounts` (phase 3 of docs/design/accounts-collab-
//! office.md, #1548): a session-bus portal that gives a Flatpak app the
//! person's identity, after consent, and never a token or a private key.
//!
//! The caller is identified from `/proc/<pid>/root/.flatpak-info` ([`caller`]);
//! the decisions live in [`core`]; [`service`] is the bus interface.
//! The binary serves the interface with [`host::HostBackend`], which keeps
//! grants in the permission store and queries `org.tunaos.Identity1`;
//! consent asks through the desktop Access dialog, and an app without a
//! grant is refused if no verdict can be obtained.
//! Follow-ups: the `SignIn` browser launch, the Settings → Apps revocation
//! row, and the Flatpak test-app proof journey.

pub mod caller;
pub mod core;
pub mod host;
pub mod service;

pub use service::{BUS_NAME, INTERFACE, OBJECT_PATH};
