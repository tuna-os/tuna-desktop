//! Google Drive, as far as ADR 0020's slice 5 has gone (sub-slice 5): a probe
//! that measures the token that GNOME Online Accounts (GOA) gives for a
//! `google` account. There is no Google Drive engine yet, and no account
//! syncs.
//!
//! [`Probe`] records which scopes the token was granted and the answer to one
//! read-only `files.list`. The token comes from a [`TokenSource`], such as the
//! one [`goa_token_source`] makes, and is held in [`Zeroizing`](zeroize)
//! memory only.
//!
//! It has run only against the GOA stand-in and the mock in
//! `tests/support/google.rs`: what a GOA built with `google_files` and a
//! freshly added Google account gives is still to be measured.

use std::collections::HashMap;

use zbus::fdo::ObjectManagerProxy;
use zbus::{Connection, OwnedObjectPath, OwnedVariant};

use crate::accounts::{token_source, ACCOUNT, BUS_NAME, MANAGER_PATH, OAUTH2_BASED};
use crate::engine::EngineError;
use crate::webdav::other;

mod probe;
pub use probe::{Listing, Probe, Report, DRIVE_URL, TOKENINFO_URL};

pub use crate::onedrive::TokenSource;

/// The provider type of Google in GOA.
const GOOGLE: &str = "google";

/// A source of the access token of the `google` account in GOA, asked for
/// when the probe runs. `account` is the account's `Id`: it may be left out
/// when there is only one Google account with `OAuth2Based`. Errors say only
/// what was wrong, never what GOA said.
pub async fn goa_token_source(
    connection: &Connection,
    account: Option<&str>,
) -> Result<TokenSource, EngineError> {
    let manager = ObjectManagerProxy::builder(connection)
        .destination(BUS_NAME)
        .path(MANAGER_PATH)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(|_| other("Online Accounts cannot be reached"))?;
    let objects = manager
        .get_managed_objects()
        .await
        .map_err(|_| other("Online Accounts cannot list its accounts"))?;
    type Properties = HashMap<String, OwnedVariant>;
    let text = |properties: &Properties, name: &str| {
        let value = <&str>::try_from(&**properties.get(name)?).ok()?;
        Some(value.to_owned())
    };
    let mut found: Vec<&OwnedObjectPath> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let interface = |wanted: &str| {
                let mut all = interfaces.iter();
                all.find_map(|(name, properties)| (name.as_str() == wanted).then_some(properties))
            };
            let properties = interface(ACCOUNT)?;
            interface(OAUTH2_BASED)?;
            let google = text(properties, "ProviderType").as_deref() == Some(GOOGLE);
            let named = account.is_none_or(|id| text(properties, "Id").as_deref() == Some(id));
            (google && named).then_some(path)
        })
        .collect();
    found.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    match found.as_slice() {
        [] => Err(other("there is no Google account that gives a token")),
        [path] => Ok(token_source(connection.clone(), (*path).clone())),
        _ => Err(other("there is more than one Google account: name one")),
    }
}
