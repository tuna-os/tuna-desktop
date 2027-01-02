//! Cloud drives (#1977): the contract the shell and apps see, and the sync
//! core behind it. `docs/adr/0020-cloud-drive-service.md` records the design.
//!
//! - [`engine::Engine`] is what a storage service must do.
//! - [`webdav::WebDav`] is the engine for Nextcloud, over WebDAV. Against a
//!   real Nextcloud only its share changes have been run; the rest has been
//!   tested only against the server in `tests/support`.
//! - [`onedrive::OneDrive`] is a read-only engine for OneDrive, over Microsoft
//!   Graph. No account uses it yet, and it has been run only against the mock
//!   in `tests/support`, not a real Microsoft account. [`onedrive::Probe`]
//!   measures, in a scratch folder, what OneDrive does with a conditional
//!   write; it too has run only against the mock.
//! - [`gdrive::Probe`] measures the scopes of the token that GOA gives for a
//!   Google account, and one `files.list`. There is no Google Drive engine, and
//!   the probe has run only against the GOA stand-in and a mock.
//! - [`drive::Drive`] keeps a local folder in step with an engine, uploads
//!   the new files it finds there, and keeps its pins and synced versions
//!   across a restart.
//! - [`mount::mount`] mounts a drive at its public root, for reading and
//!   writing, with online-only files that download when opened.
//! - [`guard`] keeps programs from downloading all of a mounted drive.
//! - [`service`] serves drives as `org.tuna.CloudDrive1`, and syncs them by
//!   itself on a [`schedule::Schedule`] once told to start. It can also pause by
//!   itself on a metered connection and in power-saver mode. It also answers the
//!   shell's search with files found on the drives, and lists those modified
//!   last (`ListRecent`).
//! - [`accounts::follow`] gives a running service a drive for each Nextcloud
//!   account in GNOME Online Accounts, and follows their changes.
//!   [`accounts::open`] reads them only once.
//! - [`open::open`] opens the stand-in of a web-only item in the browser.
//! - [`process`] finds and checks the folders of the `tuna-clouddrive` binary
//!   (`main.rs`), which runs all of this on the session bus.
//!
//! The packages ship the binary and its user unit, but nothing enables or
//! starts it. It has been tested only against stand-ins, not a real Online
//! Accounts or Nextcloud.

// The mock remote in `tests/support` names this crate as the integration
// tests do.
#[cfg(test)]
extern crate self as tuna_clouddrive;
#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;

pub mod accounts;
mod catalogue;
mod conditions;
pub mod drive;
pub mod engine;
pub mod gdrive;
pub mod guard;
pub mod mount;
pub mod onedrive;
pub mod open;
mod pause;
pub mod process;
pub mod schedule;
pub mod service;
mod store;
mod tree;
mod watch;
pub mod webdav;
