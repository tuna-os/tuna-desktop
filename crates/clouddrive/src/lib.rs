//! Cloud drives (#1977): the contract the shell and apps see, and the sync
//! core behind it. `docs/adr/0017-cloud-drive-service.md` records the design.
//!
//! - [`engine::Engine`] is what a storage service must do. No real engine
//!   exists yet; the tests have an in-memory one.
//! - [`drive::Drive`] keeps a local folder in step with an engine.
//! - [`service`] serves drives as `org.tuna.CloudDrive1`.
//!
//! This is a library only: nothing installs or starts it.

pub mod drive;
pub mod engine;
pub mod service;
mod tree;
