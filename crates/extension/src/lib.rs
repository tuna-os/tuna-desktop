//! Tuna Desktop extension API, version 1 (spek 005, ADR 0012).
//!
//! An extension is its own process. The shell (`tuna-shell-gtk`) finds
//! it through a [manifest](crate::manifest), launches it with one end of a
//! socket pair as its standard input, and talks to it with
//! length-prefixed JSON frames ([`protocol`]). Everything an extension
//! may do to the shell is a declared, granted and revocable
//! [`Capability`]; the shell's [`broker::Session`] checks every
//! request against the grant and the [`limits`] before anything is
//! drawn. A crash, hang, oversized frame or protocol violation counts
//! against the [`supervisor::RestartBudget`]; once it is spent the
//! extension stays off for the session with a visible notice.
//!
//! The processes that run extensions live here too: [`service`] is the
//! loop of the `tuna-extension-broker` binary, which owns the extension
//! processes so a shell restart restarts none ([`link`] is the shell's
//! connection to it).
//!
//! The same crate is the SDK an extension links: [`sdk::Extension`]
//! connects, says hello, answers the shell's heartbeat and hands the
//! extension its [`protocol::Event`]s.
//!
//! The crate is toolkit-free: no GTK, GLib, D-Bus or Wayland, so both
//! the shell and the smallest extension link it
//! (`.crate-boundaries.toml`, rule `extension-api`).

pub mod broker;
pub mod capability;
pub mod discovery;
pub mod limits;
pub mod link;
pub mod manifest;
pub mod protocol;
pub mod registry;
pub mod sdk;
pub mod service;
pub mod supervisor;
pub mod tray;

pub use capability::Capability;
pub use manifest::Manifest;

/// The protocol major this crate speaks. Within a major the schema is
/// append-only: new requests and new optional fields only (ADR 0012).
pub const API_VERSION: u32 = 1;
