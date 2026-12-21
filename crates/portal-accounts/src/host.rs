//! The backend the binary runs today.
//!
//! Grants live in the `xdg-permission-store` (table `accounts`, id
//! `identity`, one entry per app with `yes` or `no`), so they survive
//! restarts and can be revoked from outside. Identity and collaborator
//! lookups query `org.tunaos.Identity1` (`WhoAmI`, `ResolveUser`,
//! `ResolveKey`) and copy only public fields, never a token or private
//! key. No shell consent dialog or sign-in browser launch is wired in yet,
//! so a first request is refused (and not remembered) and `SignIn` fails.
//! Failing closed keeps the service safe to activate while those land.

use std::collections::HashMap;

use crate::core::{Backend, Collaborator, Fut, Identity, PortalError, SignInHint};

const STORE_NAME: &str = "org.freedesktop.impl.portal.PermissionStore";
const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const STORE_IFACE: &str = "org.freedesktop.impl.portal.PermissionStore";
pub const TABLE: &str = "accounts";
pub const RESOURCE: &str = "identity";

const ID_NAME: &str = "org.tunaos.Identity1";
const ID_PATH: &str = "/org/tunaos/Identity1";
const ID_IFACE: &str = "org.tunaos.Identity1";
const ID_NO_ACCOUNT: &str = "org.tunaos.Identity1.Error.NoAccount";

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

/// Map an `org.tunaos.Identity1` error: no account is its own verdict.
fn id_error(e: zbus::Error) -> PortalError {
    match &e {
        zbus::Error::MethodError(name, _, _) if name.as_str() == ID_NO_ACCOUNT => {
            PortalError::NoAccount
        }
        _ => failed(e),
    }
}

/// A string field of a `WhoAmI` reply, if present with that type.
fn text(map: &mut HashMap<String, zbus::OwnedVariant>, key: &str) -> Option<String> {
    map.remove(key).and_then(|v| String::try_from(v).ok())
}

/// Build the identity from a `WhoAmI` reply, copying only public fields.
fn identity_from(mut map: HashMap<String, zbus::OwnedVariant>) -> Result<Identity, PortalError> {
    let user_id = text(&mut map, "user-id")
        .filter(|u| !u.is_empty())
        .ok_or_else(|| failed("WhoAmI has no user-id"))?;
    let homeserver_url =
        text(&mut map, "homeserver-url").ok_or_else(|| failed("WhoAmI has no homeserver-url"))?;
    let p2panda_key =
        text(&mut map, "p2panda-key").ok_or_else(|| failed("WhoAmI has no p2panda-key"))?;
    Ok(Identity {
        user_id,
        display_name: text(&mut map, "display-name").unwrap_or_default(),
        avatar: text(&mut map, "avatar").unwrap_or_default(),
        homeserver_url,
        p2panda_key,
    })
}

/// Whether a query names a Matrix user (`@user:server`) rather than a key.
fn is_user_id(query: &str) -> bool {
    query.starts_with('@') && query.contains(':')
}

#[derive(Debug, Default)]
pub struct HostBackend {
    /// `None` connects to the session bus on first use.
    conn: Option<zbus::Connection>,
}

impl HostBackend {
    /// A backend on a given (test) connection.
    #[cfg(test)]
    pub fn on(conn: zbus::Connection) -> Self {
        Self { conn: Some(conn) }
    }

    async fn connection(&self) -> Result<zbus::Connection, PortalError> {
        match &self.conn {
            Some(c) => Ok(c.clone()),
            None => zbus::Connection::session().await.map_err(failed),
        }
    }

    async fn store(&self) -> Result<zbus::Proxy<'static>, PortalError> {
        let conn = self.connection().await?;
        zbus::Proxy::new(&conn, STORE_NAME, STORE_PATH, STORE_IFACE)
            .await
            .map_err(failed)
    }

    async fn identity_proxy(&self) -> Result<zbus::Proxy<'static>, PortalError> {
        let conn = self.connection().await?;
        zbus::Proxy::new(&conn, ID_NAME, ID_PATH, ID_IFACE)
            .await
            .map_err(failed)
    }
}

impl Backend for HostBackend {
    fn identity(&self) -> Fut<'_, Identity> {
        Box::pin(async {
            let proxy = self.identity_proxy().await?;
            let map: HashMap<String, zbus::OwnedVariant> =
                proxy.call("WhoAmI", &()).await.map_err(id_error)?;
            identity_from(map)
        })
    }
    fn resolve(&self, query: &str) -> Fut<'_, Option<Collaborator>> {
        let query = query.to_owned();
        Box::pin(async move {
            let proxy = self.identity_proxy().await?;
            if is_user_id(&query) {
                let (keys, verified): (Vec<String>, bool) = proxy
                    .call("ResolveUser", &(query.as_str(),))
                    .await
                    .map_err(id_error)?;
                Ok((!keys.is_empty()).then(|| Collaborator {
                    user_id: query,
                    display_name: String::new(),
                    verified,
                }))
            } else {
                let (user_id, verified): (String, bool) = proxy
                    .call("ResolveKey", &(query.as_str(),))
                    .await
                    .map_err(id_error)?;
                Ok((!user_id.is_empty()).then(|| Collaborator {
                    user_id,
                    display_name: String::new(),
                    verified,
                }))
            }
        })
    }
    fn grant(&self, app: &str) -> Fut<'_, Option<bool>> {
        let app = app.to_owned();
        Box::pin(async move {
            let store = self.store().await?;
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
            let store = self.store().await?;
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
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex};
    use zbus::{OwnedVariant as OwnedValue, Variant as Value};

    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "org.tunaos.Identity1.Error")]
    enum IdErr {
        #[zbus(error)]
        ZBus(zbus::Error),
        NoAccount(String),
        RestoreNeeded(String),
        Failed(String),
    }

    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "org.freedesktop.portal.Error")]
    enum StoreErr {
        #[zbus(error)]
        ZBus(zbus::Error),
        NotFound(String),
    }

    /// A fake `org.tunaos.Identity1`; `mode` picks the `WhoAmI` outcome.
    struct FakeId {
        mode: &'static str,
    }

    #[zbus::interface(name = "org.tunaos.Identity1")]
    impl FakeId {
        #[zbus(name = "WhoAmI")]
        async fn who_am_i(&self) -> Result<HashMap<String, Value<'static>>, IdErr> {
            let mut m: HashMap<String, Value<'static>> = HashMap::new();
            match self.mode {
                "no-account" => return Err(IdErr::NoAccount("none".into())),
                "restore" => return Err(IdErr::RestoreNeeded("restore".into())),
                "failed" => return Err(IdErr::Failed("boom".into())),
                _ => {}
            }
            let user = if self.mode == "empty-user" {
                ""
            } else {
                "@a:example.org"
            };
            m.insert("user-id".into(), Value::from(user));
            if self.mode != "no-key" {
                m.insert("p2panda-key".into(), Value::from("abcd"));
            }
            m.insert("homeserver-url".into(), Value::from("https://example.org"));
            m.insert("access-token".into(), Value::from("SECRET-TOKEN"));
            m.insert("private-key".into(), Value::from("SECRET-KEY"));
            m.insert("device-id".into(), Value::from("DEV"));
            if self.mode == "named" {
                m.insert("display-name".into(), Value::from("Ann"));
                m.insert("avatar".into(), Value::from("mxc://x/y"));
            }
            Ok(m)
        }

        #[zbus(name = "ResolveUser")]
        async fn resolve_user(&self, user_id: String) -> Result<(Vec<String>, bool), IdErr> {
            match user_id.as_str() {
                "@v:example.org" => Ok((vec!["k1".into()], true)),
                "@u:example.org" => Ok((vec!["k2".into()], false)),
                "@err:example.org" => Err(IdErr::NoAccount("none".into())),
                _ => Ok((vec![], false)),
            }
        }

        #[zbus(name = "ResolveKey")]
        async fn resolve_key(&self, key: String) -> Result<(String, bool), IdErr> {
            match key.as_str() {
                "verified" => Ok(("@v:example.org".into(), true)),
                "unverified" => Ok(("@u:example.org".into(), false)),
                "err" => Err(IdErr::Failed("boom".into())),
                _ => Ok((String::new(), false)),
            }
        }
    }

    /// A fake permission store keeping one table in memory.
    #[derive(Default, Clone)]
    struct FakeStore {
        rows: Arc<Mutex<HashMap<String, Vec<String>>>>,
    }

    #[zbus::interface(name = "org.freedesktop.impl.portal.PermissionStore")]
    impl FakeStore {
        async fn lookup(
            &self,
            _table: String,
            _id: String,
        ) -> Result<(HashMap<String, Vec<String>>, OwnedValue), StoreErr> {
            let rows = self.rows.lock().unwrap().clone();
            if rows.is_empty() {
                return Err(StoreErr::NotFound("no row".into()));
            }
            Ok((rows, OwnedValue::try_from(Value::from(0u8)).unwrap()))
        }

        async fn set_permission(
            &self,
            _table: String,
            _create: bool,
            _id: String,
            app: String,
            perms: Vec<String>,
        ) {
            self.rows.lock().unwrap().insert(app, perms);
        }
    }

    /// A backend wired to fake services over an in-process peer socket.
    fn backend(mode: &'static str, store: FakeStore) -> (HostBackend, zbus::Connection) {
        let (server_end, client_end) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            zbus::block_on(
                zbus::connection::Builder::unix_stream(server_end)
                    .server(zbus::Guid::generate())
                    .p2p()
                    .serve_at(ID_PATH, FakeId { mode })
                    .serve_at(STORE_PATH, store)
                    .build(),
            )
            .unwrap()
        });
        let client = zbus::block_on(
            zbus::connection::Builder::unix_stream(client_end)
                .p2p()
                .build(),
        )
        .unwrap();
        let server = server.join().unwrap();
        (HostBackend::on(client), server)
    }

    fn run<T>(f: Fut<'_, T>) -> Result<T, PortalError> {
        zbus::block_on(f)
    }

    #[test]
    fn bound_identity_carries_no_token_or_private_key() {
        let (b, _s) = backend("bound", FakeStore::default());
        let id = run(b.identity()).unwrap();
        assert_eq!(id.user_id, "@a:example.org");
        assert_eq!(id.homeserver_url, "https://example.org");
        assert_eq!(id.p2panda_key, "abcd");
        assert_eq!(id.display_name, "");
        assert_eq!(id.avatar, "");
        let dump = format!("{id:?}");
        assert!(!dump.contains("SECRET"), "{dump}");
    }

    #[test]
    fn optional_display_name_and_avatar_are_copied() {
        let (b, _s) = backend("named", FakeStore::default());
        let id = run(b.identity()).unwrap();
        assert_eq!(id.display_name, "Ann");
        assert_eq!(id.avatar, "mxc://x/y");
    }

    #[test]
    fn missing_or_empty_fields_fail() {
        for mode in ["empty-user", "no-key"] {
            let (b, _s) = backend(mode, FakeStore::default());
            assert!(
                matches!(run(b.identity()), Err(PortalError::Failed(_))),
                "{mode}"
            );
        }
    }

    #[test]
    fn identity_errors_map() {
        let (b, _s) = backend("no-account", FakeStore::default());
        assert_eq!(run(b.identity()), Err(PortalError::NoAccount));
        for mode in ["restore", "failed"] {
            let (b, _s) = backend(mode, FakeStore::default());
            assert!(
                matches!(run(b.identity()), Err(PortalError::Failed(_))),
                "{mode}"
            );
        }
    }

    #[test]
    fn resolve_user_and_key() {
        let (b, _s) = backend("bound", FakeStore::default());
        let c = run(b.resolve("@v:example.org")).unwrap().unwrap();
        assert_eq!((c.user_id.as_str(), c.verified), ("@v:example.org", true));
        let c = run(b.resolve("@u:example.org")).unwrap().unwrap();
        assert!(!c.verified);
        assert_eq!(run(b.resolve("@nobody:example.org")), Ok(None));
        let c = run(b.resolve("verified")).unwrap().unwrap();
        assert_eq!((c.user_id.as_str(), c.verified), ("@v:example.org", true));
        let c = run(b.resolve("unverified")).unwrap().unwrap();
        assert!(!c.verified);
        assert_eq!(run(b.resolve("unknown")), Ok(None));
        assert_eq!(
            run(b.resolve("@err:example.org")),
            Err(PortalError::NoAccount)
        );
        assert!(matches!(run(b.resolve("err")), Err(PortalError::Failed(_))));
    }

    #[test]
    fn grants_round_trip_over_the_bus() {
        let (b, _s) = backend("bound", FakeStore::default());
        assert_eq!(run(b.grant("a.App")), Ok(None));
        run(b.set_grant("a.App", true)).unwrap();
        run(b.set_grant("b.App", false)).unwrap();
        assert_eq!(run(b.grant("a.App")), Ok(Some(true)));
        assert_eq!(run(b.grant("b.App")), Ok(Some(false)));
        assert_eq!(run(b.grant("c.App")), Ok(None));
    }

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
