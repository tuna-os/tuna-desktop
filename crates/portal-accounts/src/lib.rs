//! `org.tunaos.portal.Accounts` (phase 3 of docs/design/accounts-collab-
//! office.md, #1548): a session-bus portal that gives a Flatpak app the
//! person's identity, after consent, and never a token or a private key.
//! With a second consent an app adds its own public key to that identity
//! (`AddAppKey`, ADR 0033).
//!
//! The caller is identified from `/proc/<pid>/root/.flatpak-info` ([`caller`]);
//! the decisions live in [`core`]; [`service`] is the bus interface.
//! The binary serves the interface with [`host::HostBackend`], which keeps
//! grants in the permission store and queries `org.tunaos.Identity1`;
//! consent asks through the shell's Access dialog ([`shell`]) or the GTK
//! backend's, and an app without a
//! grant is refused if no verdict can be obtained. `SignIn` opens the app's
//! own OAuth authorization request in the browser with the person filled in;
//! filling in the signed-in user needs the same grant as `GetIdentity`.
//! The Arch and Fedora packages install it D-Bus activated, through
//! `tuna-portal-accounts.service`.
//! `scripts/tuna-accounts-portal-proof` calls it as a sandboxed app, and
//! `scripts/tuna-accounts-flatpak-proof` (#2457) as an installed Flatpak,
//! with the real consent dialog and a real browser.
//! Follow-ups: the Settings → Apps revocation row belongs to tuna-os/ohio;
//! the proposal to xdg-desktop-portal is tracked in #1549.

pub mod caller;
pub mod core;
pub mod host;
pub mod service;
pub mod shell;

pub use service::{BUS_NAME, INTERFACE, OBJECT_PATH};
