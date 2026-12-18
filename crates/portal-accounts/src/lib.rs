//! `org.tunaos.portal.Accounts` (phase 3 of docs/design/accounts-collab-
//! office.md, #1548): a session-bus portal that gives a Flatpak app the
//! person's identity, after consent, and never a token or a private key.
//!
//! The caller is identified from `/proc/<pid>/root/.flatpak-info` ([`caller`]);
//! the decisions live in [`core`]; [`service`] is the bus interface.
//! Follow-ups: the shell consent dialog, the Settings → Apps revocation
//! row, the browser OAuth device flow behind `SignIn`, and the Flatpak
//! test-app journey. Today only the `Backend` trait and a test fake exist;
//! a real backend, a binary and the D-Bus activation file come later, and
//! no binary or proof lane links this crate yet.

pub mod caller;
pub mod core;
pub mod service;

pub use service::{BUS_NAME, INTERFACE, OBJECT_PATH};
