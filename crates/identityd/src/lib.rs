//! tuna-identityd: Tuna Accounts' identity service (phase 2 of
//! docs/design/accounts-collab-office.md, #1547).
//!
//! It is the only process that uses the Online Accounts Matrix account's
//! identity device. It makes one p2panda Ed25519 identity per person, keeps
//! it in the Secret Service, binds it to the Matrix ID ([`binding`]) and
//! answers `org.tunaos.Identity1` on the session bus ([`service`]'s docs
//! describe the API).
//!
//! Not here yet, each a follow-up on #1547: the Matrix device signature and
//! cross-signing checks (matrix-sdk-crypto), the 4S backup
//! `org.tunaos.p2panda.identity`, publishing the MSC4133 profile field, and
//! resolving peers.

pub mod binding;
mod goa;
mod keystore;
mod service;

pub use service::{ServeError, BUS_NAME, INTERFACE, OBJECT_PATH};

/// Serves `org.tunaos.Identity1` on `connection`, keeping the identity in
/// the host's Secret Service, until the connection closes.
pub async fn run(connection: zbus::Connection) -> Result<(), ServeError> {
    let store = keystore::Oo7Store::new(connection.clone());
    service::serve(connection, store).await
}
