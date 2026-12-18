//! The backend the binary runs today.
//!
//! Grants live in the `xdg-permission-store` (table `accounts`, id
//! `identity`, one entry per app with `yes` or `no`), so they survive
//! restarts and can be revoked from outside. No shell consent dialog or
//! identity service is wired in yet, so a first request is refused (and
//! not remembered) and `GetIdentity` has no account to report. Failing
//! closed keeps the service safe to activate while those pieces land.

use std::collections::HashMap;

use crate::core::{Backend, Collaborator, Fut, Identity, PortalError, SignInHint};

const STORE_NAME: &str = "org.freedesktop.impl.portal.PermissionStore";
const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const STORE_IFACE: &str = "org.freedesktop.impl.portal.PermissionStore";
pub const TABLE: &str = "accounts";
pub const RESOURCE: &str = "identity";

/// The permission-store entry for a verdict.
pub fn encode_grant(allow: bool) -> Vec<String> {
    vec![(if allow { "yes" } else { "no" }).to_owned()]
}

/// The verdict an entry records; anything unrecognised is "ask again".
pub fn decode_grant(entry: &[String]) -> Option<bool> {
    match entry.first().map(String::as_str) {
        Some("yes") => Some(true),
        Some("no") => Some(false),
        _ => None,
    }
}

/// The verdict stored for `app` in a `Lookup` reply.
pub fn verdict(perms: &HashMap<String, Vec<String>>, app: &str) -> Option<bool> {
    perms.get(app).and_then(|e| decode_grant(e))
}

/// The store's error for a missing table or row: nobody has been asked.
pub fn is_not_found(error_name: &str) -> bool {
    error_name == "org.freedesktop.portal.Error.NotFound"
}

fn failed(e: impl std::fmt::Display) -> PortalError {
    PortalError::Failed(e.to_string())
}

#[derive(Debug, Default)]
pub struct HostBackend;

impl HostBackend {
    async fn store() -> Result<zbus::Proxy<'static>, PortalError> {
        let conn = zbus::Connection::session().await.map_err(failed)?;
        zbus::Proxy::new(&conn, STORE_NAME, STORE_PATH, STORE_IFACE)
            .await
            .map_err(failed)
    }
}

impl Backend for HostBackend {
    fn identity(&self) -> Fut<'_, Identity> {
        Box::pin(async { Err(PortalError::NoAccount) })
    }
    fn resolve(&self, _query: &str) -> Fut<'_, Option<Collaborator>> {
        Box::pin(async { Ok(None) })
    }
    fn grant(&self, app: &str) -> Fut<'_, Option<bool>> {
        let app = app.to_owned();
        Box::pin(async move {
            let store = Self::store().await?;
            let reply: Result<(HashMap<String, Vec<String>>, zbus::OwnedVariant), _> =
                store.call("Lookup", &(TABLE, RESOURCE)).await;
            match reply {
                Ok((perms, _)) => Ok(verdict(&perms, &app)),
                // No table or no row yet: nobody has been asked.
                Err(zbus::Error::MethodError(name, _, _)) if is_not_found(name.as_str()) => {
                    Ok(None)
                }
                Err(e) => Err(failed(e)),
            }
        })
    }
    fn set_grant(&self, app: &str, allow: bool) -> Fut<'_, ()> {
        let app = app.to_owned();
        Box::pin(async move {
            let store = Self::store().await?;
            store
                .call::<_, _, ()>(
                    "SetPermission",
                    &(TABLE, true, RESOURCE, app, encode_grant(allow)),
                )
                .await
                .map_err(failed)
        })
    }
    fn consent(&self, _app: &str) -> Fut<'_, Option<bool>> {
        // No dialog yet: no verdict, so nothing is stored.
        Box::pin(async { Ok(None) })
    }
    fn open_sign_in(&self, _hint: SignInHint) -> Fut<'_, ()> {
        Box::pin(async { Err(PortalError::NoAccount) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_round_trip_through_the_store_entry() {
        assert_eq!(decode_grant(&encode_grant(true)), Some(true));
        assert_eq!(decode_grant(&encode_grant(false)), Some(false));
        assert_eq!(decode_grant(&[]), None);
        assert_eq!(decode_grant(&["maybe".to_owned()]), None);
    }

    #[test]
    fn lookup_honours_yes_denies_no_and_asks_otherwise() {
        let perms = HashMap::from([
            ("yes.App".to_owned(), encode_grant(true)),
            ("no.App".to_owned(), encode_grant(false)),
        ]);
        assert_eq!(verdict(&perms, "yes.App"), Some(true));
        assert_eq!(verdict(&perms, "no.App"), Some(false));
        assert_eq!(verdict(&perms, "new.App"), None);
        assert!(is_not_found("org.freedesktop.portal.Error.NotFound"));
        assert!(!is_not_found("org.freedesktop.portal.Error.Failed"));
    }
}
