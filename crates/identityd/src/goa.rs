//! The Online Accounts Matrix account, as tuna-os/gnome-online-accounts'
//! Matrix provider (phase 1) exposes it: an account object under GOA's
//! ObjectManager with `org.gnome.OnlineAccounts.Matrix` (UserId,
//! HomeserverUrl, DeviceId, AccountManagementUrl) and
//! `org.gnome.OnlineAccounts.OAuth2Based` (GetAccessToken).

use std::collections::HashMap;

use zbus::fdo::{ManagedObjects, ObjectManagerProxy};
use zbus::{OwnedObjectPath, OwnedVariant};
use zeroize::Zeroizing;

pub(crate) const BUS_NAME: &str = "org.gnome.OnlineAccounts";
pub(crate) const MANAGER_PATH: &str = "/org/gnome/OnlineAccounts";
pub(crate) const MATRIX_INTERFACE: &str = "org.gnome.OnlineAccounts.Matrix";
pub(crate) const OAUTH2_INTERFACE: &str = "org.gnome.OnlineAccounts.OAuth2Based";

/// A Matrix account's identity device, from its D-Bus properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MatrixAccount {
    pub path: OwnedObjectPath,
    pub user_id: String,
    pub homeserver_url: String,
    pub device_id: String,
    pub account_management_url: String,
}

/// The Matrix accounts among GOA's objects, ordered by object path. An
/// object without a user or device ID is skipped: it is not signed in.
pub(crate) fn matrix_accounts(objects: &ManagedObjects) -> Vec<MatrixAccount> {
    let mut accounts: Vec<MatrixAccount> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let properties = interfaces
                .iter()
                .find(|(name, _)| name.as_str() == MATRIX_INTERFACE)
                .map(|(_, properties)| properties)?;
            let user_id = string(properties, "UserId")?;
            let device_id = string(properties, "DeviceId")?;
            if user_id.is_empty() || device_id.is_empty() {
                return None;
            }
            Some(MatrixAccount {
                path: path.clone(),
                user_id,
                device_id,
                homeserver_url: string(properties, "HomeserverUrl").unwrap_or_default(),
                account_management_url: string(properties, "AccountManagementUrl")
                    .unwrap_or_default(),
            })
        })
        .collect();
    accounts.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
    accounts
}

fn string(properties: &HashMap<String, OwnedVariant>, name: &str) -> Option<String> {
    let value = properties.get(name)?;
    <&str>::try_from(&**value).ok().map(str::to_owned)
}

/// The Matrix account the identity binds to: the first by object path.
/// None when there is none or when Online Accounts is not installed.
///
/// Several Matrix accounts are not expected (the provider makes one
/// identity device per account, and the design binds one person); which one
/// to bind when there are several is a follow-up on #1547.
pub(crate) async fn find_matrix_account(
    connection: &zbus::Connection,
) -> zbus::Result<Option<MatrixAccount>> {
    let manager = object_manager(connection).await?;
    let objects = match manager.get_managed_objects().await {
        Ok(objects) => objects,
        Err(zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)) => {
            return Ok(None)
        }
        Err(error) => return Err(error.into()),
    };
    let accounts = matrix_accounts(&objects);
    if accounts.len() > 1 {
        eprintln!(
            "tuna-identityd: {} Matrix accounts; binding {}",
            accounts.len(),
            accounts[0].user_id
        );
    }
    Ok(accounts.into_iter().next())
}

/// GOA's ObjectManager, uncached (it has no properties to cache).
pub(crate) async fn object_manager(
    connection: &zbus::Connection,
) -> zbus::Result<ObjectManagerProxy<'static>> {
    ObjectManagerProxy::builder(connection)
        .destination(BUS_NAME)
        .path(MANAGER_PATH)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

/// The account's access token (GOA refreshes it as needed). It is the
/// identity device's token: it is held only as long as the caller needs
/// it, wiped on drop, and never logged or returned over D-Bus.
pub(crate) async fn access_token(
    connection: &zbus::Connection,
    account: &MatrixAccount,
) -> zbus::Result<Zeroizing<String>> {
    let reply = connection
        .call_method(
            Some(BUS_NAME),
            account.path.as_str(),
            Some(OAUTH2_INTERFACE),
            "GetAccessToken",
            &(),
        )
        .await?;
    let (token, _expires_in): (String, i32) = reply.body().deserialize()?;
    Ok(Zeroizing::new(token))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::names::OwnedInterfaceName;
    use zbus::Variant as Value;

    fn object(
        path: &str,
        interface: &str,
        properties: &[(&str, &str)],
    ) -> (
        OwnedObjectPath,
        HashMap<OwnedInterfaceName, HashMap<String, OwnedVariant>>,
    ) {
        let properties = properties
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    OwnedVariant::try_from(Value::from(*v)).unwrap(),
                )
            })
            .collect();
        (
            OwnedObjectPath::try_from(path).unwrap(),
            HashMap::from([(OwnedInterfaceName::try_from(interface).unwrap(), properties)]),
        )
    }

    #[test]
    fn matrix_accounts_are_read_from_goas_objects_in_path_order() {
        let objects: ManagedObjects = [
            object(
                "/org/gnome/OnlineAccounts/Accounts/account_2",
                MATRIX_INTERFACE,
                &[
                    ("UserId", "@bob:example.org"),
                    ("DeviceId", "TUNABOB"),
                    ("HomeserverUrl", "https://matrix.example.org"),
                    ("AccountManagementUrl", ""),
                ],
            ),
            object(
                "/org/gnome/OnlineAccounts/Accounts/account_1",
                MATRIX_INTERFACE,
                &[
                    ("UserId", "@alice:example.org"),
                    ("DeviceId", "TUNAALICE"),
                    ("HomeserverUrl", "https://matrix.example.org"),
                    ("AccountManagementUrl", "https://auth.example.org/account"),
                ],
            ),
            object(
                "/org/gnome/OnlineAccounts/Accounts/account_0",
                "org.gnome.OnlineAccounts.Mail",
                &[("EmailAddress", "alice@example.org")],
            ),
            object(
                "/org/gnome/OnlineAccounts/Accounts/account_3",
                MATRIX_INTERFACE,
                &[("UserId", "@carol:example.org"), ("DeviceId", "")],
            ),
        ]
        .into_iter()
        .collect();
        let accounts = matrix_accounts(&objects);
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0].user_id, "@alice:example.org");
        assert_eq!(accounts[0].device_id, "TUNAALICE");
        assert_eq!(
            accounts[0].account_management_url,
            "https://auth.example.org/account"
        );
        assert_eq!(accounts[1].user_id, "@bob:example.org");
    }
}
