//! tuna-identityd: Tuna Accounts' identity service (phase 2 of
//! docs/design/accounts-collab-office.md, #1547).
//!
//! It is the only process that uses the Online Accounts Matrix account's
//! identity device. It makes one p2panda Ed25519 identity per person, keeps
//! it in the Secret Service, binds it to the Matrix ID ([`binding`]), signs
//! the binding with the identity device's Matrix key (`device`), backs the
//! key up in the account's secret storage and restores it on another
//! machine (`backup`), publishes the binding as the MSC4133 profile field
//! on opt-in, binds the Matrix account the person chose when there are
//! several (`choice`), verifies Matrix cross-signing (`cross_signing`), and answers
//! `org.tunaos.Identity1` on the session bus (`service`'s docs describe
//! the API). Apps' own public keys join the binding through
//! the Accounts portal (`app_keys`, ADR 0033); their private keys stay with
//! the apps. For attended remote help it signs a pairing transcript, and
//! nothing else, for the installed `tuna-assisted` (`assist`, ADR 0023).
//!
//! matrix-sdk-crypto is used without its `OlmMachine` and crypto store:
//! the device's `Account` and the secret storage key are synchronous, so
//! nothing here starts the tokio runtime that crate's dependencies link.
//! The few client-server calls go through ureq on blocking threads.
//!
//! It has no interactive SAS verification: the person verifies a peer (SAS
//! or QR) in any Matrix client, and the daemon only reads the cross-signing
//! signatures that leaves on the homeserver (`cross_signing`).

mod app_keys;
mod assist;
mod backup;
pub mod binding;
mod choice;
mod cross_signing;
mod device;
mod goa;
mod keystore;
#[cfg(test)]
mod live_tests;
mod matrix;
mod service;

pub use assist::{CallerPolicy, Callers, ASSIST_BUS_NAME, PORTAL_BUS_NAME};
pub use service::{ServeError, BUS_NAME, INTERFACE, OBJECT_PATH};

/// Serves `org.tunaos.Identity1` on `connection`, keeping the identity in
/// the host's Secret Service, until the connection closes. `callers` says who
/// may ask for a pairing signature or add an app's key; the daemon passes
/// [`Callers::installed`].
pub async fn run(connection: zbus::Connection, callers: Callers) -> Result<(), ServeError> {
    let store = keystore::Oo7Store::new(connection.clone());
    service::serve(connection, store, matrix::HttpApi::new(), callers).await
}
