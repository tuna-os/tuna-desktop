//! Cloud drives (#1977): the contract the shell and apps see, and the sync
//! core behind it. `docs/adr/0020-cloud-drive-service.md` records the design.
//!
//! - [`engine::Engine`] is what a storage service must do. No real engine
//!   exists yet; the tests have an in-memory one.
//! - [`drive::Drive`] keeps a local folder in step with an engine, uploads
//!   the new files it finds there, and keeps its pins and synced versions
//!   across a restart.
//! - [`service`] serves drives as `org.tuna.CloudDrive1`.
//!
//! This is a library only: nothing installs or starts it.

// The mock remote in `tests/support` names this crate as the integration
// tests do.
#[cfg(test)]
extern crate self as tuna_clouddrive;
#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;

pub mod drive;
pub mod engine;
pub mod service;
mod store;
mod tree;
