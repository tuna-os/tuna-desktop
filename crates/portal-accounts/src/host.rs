//! The backend the binary runs today.
//!
//! Grants live in the `xdg-permission-store` (table `accounts`, ids
//! `identity` and `app-key`, one entry per app with `yes` or `no`), so they
//! survive restarts and can be revoked from outside. Identity and collaborator
//! lookups query `org.tunaos.Identity1` (`WhoAmI`, `ResolveUser`,
//! `ResolveKey`) and copy only public fields, never a token or private
//! key. App keys go to `Identity1`, which admits only the
//! connection that owns the portal's bus name, so the binary hands this
//! backend that connection. Consent is asked through the shell's Access
//! dialog, or the GTK backend's where the shell has none ([`crate::shell`]); if it is
//! unavailable, the request fails closed. `SignIn` opens the app's own
//! authorization request through the desktop portal's `OpenURI`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::core::{Backend, Collaborator, Fut, Grant, Identity, PortalError, SignInHint};
use crate::shell;

const STORE_NAME: &str = "org.freedesktop.impl.portal.PermissionStore";
const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const STORE_IFACE: &str = "org.freedesktop.impl.portal.PermissionStore";
pub const TABLE: &str = "accounts";
pub const RESOURCE: &str = "identity";
pub const APP_KEY_RESOURCE: &str = "app-key";

fn resource(grant: Grant) -> &'static str {
    match grant {
        Grant::Identity => RESOURCE,
        Grant::AppKey => APP_KEY_RESOURCE,
    }
}

const ID_NAME: &str = "org.tunaos.Identity1";
const ID_PATH: &str = "/org/tunaos/Identity1";
const ID_IFACE: &str = "org.tunaos.Identity1";
const ID_NO_ACCOUNT: &str = "org.tunaos.Identity1.Error.NoAccount";

const DESKTOP_NAME: &str = "org.freedesktop.portal.Desktop";
const DESKTOP_PATH: &str = "/org/freedesktop/portal/desktop";
const OPEN_URI_IFACE: &str = "org.freedesktop.portal.OpenURI";

const ACCESS_NAME: &str = "org.freedesktop.impl.portal.desktop.gtk";
const ACCESS_PATH: &str = DESKTOP_PATH;
const ACCESS_IFACE: &str = "org.freedesktop.impl.portal.Access";
const ACCESS_REQUEST_PATH: &str = "/org/freedesktop/portal/desktop/request";
const ACCESS_BODY: &str = "This app wants your account name, picture and public key. It will never get your password or sign-in tokens.";

const APP_KEY_BODY: &str = "This app wants to add its own public key to your Matrix identity. If your identity is published, anyone can see the key and that you use this app, and what the app signs with it counts as yours. The private key stays in the app. You can remove the key at any time.";

/// The dialog's title. The backend shows only the texts it is given, never
/// the app id argument, so this is where the person reads who is asking.
fn access_title(app: &str, grant: Grant) -> String {
    match grant {
        Grant::Identity => format!("Allow {app} to access your account?"),
        Grant::AppKey => format!("Allow {app} to publish a key in your identity?"),
    }
}
static NEXT_ACCESS_REQUEST: AtomicU64 = AtomicU64::new(1);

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

pub struct HostBackend {
    /// `None` connects to the session bus on first use.
    conn: Option<zbus::Connection>,
    /// Who the shell's dialog and the compositor have to be.
    genuine: shell::Check,
}

impl Default for HostBackend {
    fn default() -> Self {
        Self {
            conn: None,
            genuine: shell::installed(),
        }
    }
}

impl HostBackend {
    /// A backend that calls from `conn`.
    pub fn on(conn: zbus::Connection) -> Self {
        Self {
            conn: Some(conn),
            ..Self::default()
        }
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
    fn grant(&self, app: &str, grant: Grant) -> Fut<'_, Option<bool>> {
        let app = app.to_owned();
        Box::pin(async move {
            let store = self.store().await?;
            let reply: Result<(HashMap<String, Vec<String>>, zbus::OwnedVariant), _> =
                store.call("Lookup", &(TABLE, resource(grant))).await;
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
    fn set_grant(&self, app: &str, grant: Grant, allow: bool) -> Fut<'_, ()> {
        let app = app.to_owned();
        Box::pin(async move {
            let store = self.store().await?;
            store
                .call::<_, _, ()>(
                    "SetPermission",
                    &(TABLE, true, resource(grant), app, encode_grant(allow)),
                )
                .await
                .map_err(failed)
        })
    }
    fn add_app_key(&self, app: &str, key: &str, signature: &str) -> Fut<'_, bool> {
        let (app, key, signature) = (app.to_owned(), key.to_owned(), signature.to_owned());
        Box::pin(async move {
            let proxy = self.identity_proxy().await?;
            proxy
                .call("AddAppKey", &(app, key, signature))
                .await
                .map_err(id_error)
        })
    }
    fn remove_app_key(&self, app: &str) -> Fut<'_, ()> {
        let app = app.to_owned();
        Box::pin(async move {
            let proxy = self.identity_proxy().await?;
            proxy
                .call::<_, _, bool>("RemoveAppKey", &(app,))
                .await
                .map(drop)
                .map_err(id_error)
        })
    }
    fn consent(&self, app: &str, grant: Grant) -> Fut<'_, Option<bool>> {
        let app = app.to_owned();
        Box::pin(async move {
            let Ok(conn) = self.connection().await else {
                return Ok(None);
            };
            let request_id = NEXT_ACCESS_REQUEST.fetch_add(1, Ordering::Relaxed);
            let handle = format!(
                "{ACCESS_REQUEST_PATH}/_tuna_{}/{request_id}",
                std::process::id()
            );
            let Ok(handle) = zbus::OwnedObjectPath::try_from(handle) else {
                return Ok(None);
            };
            // Asked by unique name, so the name can't change hands in between.
            let dialog = match shell::shell_access(&conn, &self.genuine).await {
                Some(shell) => shell.to_string(),
                None => ACCESS_NAME.to_owned(),
            };
            let Ok(proxy) = zbus::Proxy::new(&conn, dialog, ACCESS_PATH, ACCESS_IFACE).await else {
                return Ok(None);
            };
            let Ok(grant_label) = zbus::OwnedVariant::try_from(zbus::Variant::from("Allow")) else {
                return Ok(None);
            };
            let Ok(deny_label) = zbus::OwnedVariant::try_from(zbus::Variant::from("Deny")) else {
                return Ok(None);
            };
            let title = access_title(&app, grant);
            let body = match grant {
                Grant::Identity => ACCESS_BODY,
                Grant::AppKey => APP_KEY_BODY,
            };
            let options = HashMap::from([
                ("grant_label".to_owned(), grant_label),
                ("deny_label".to_owned(), deny_label),
            ]);
            let reply: Result<(u32, HashMap<String, zbus::OwnedVariant>), _> = proxy
                .call("AccessDialog", &(handle, app, "", title, "", body, options))
                .await;
            match reply {
                Ok((0, _)) => Ok(Some(true)),
                Ok((1, _)) => Ok(Some(false)),
                _ => Ok(None),
            }
        })
    }
    fn open_sign_in(&self, hint: SignInHint) -> Fut<'_, ()> {
        Box::pin(async move {
            let conn = self.connection().await?;
            let proxy = zbus::Proxy::new(&conn, DESKTOP_NAME, DESKTOP_PATH, OPEN_URI_IFACE)
                .await
                .map_err(failed)?;
            let options: HashMap<&str, zbus::Variant<'_>> = HashMap::new();
            // The reply is a request handle: the launch was accepted.
            proxy
                .call::<_, _, zbus::OwnedObjectPath>(
                    "OpenURI",
                    &("", hint.authorization_url.as_str(), options),
                )
                .await
                .map_err(failed)?;
            Ok(())
        })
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

    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "org.freedesktop.portal.Error")]
    enum AccessErr {
        #[zbus(error)]
        ZBus(zbus::Error),
        Failed(String),
    }

    #[derive(Clone)]
    struct FakeAccess {
        response: u32,
        error: bool,
        calls: Arc<Mutex<Vec<AccessCall>>>,
    }

    #[derive(Debug)]
    struct AccessCall {
        handle: String,
        app_id: String,
        parent_window: String,
        title: String,
        body: String,
        options: HashMap<String, OwnedValue>,
    }

    #[zbus::interface(name = "org.freedesktop.impl.portal.Access")]
    impl FakeAccess {
        #[allow(clippy::too_many_arguments)]
        async fn access_dialog(
            &self,
            handle: zbus::OwnedObjectPath,
            app_id: String,
            parent_window: String,
            title: String,
            _subtitle: String,
            body: String,
            options: HashMap<String, OwnedValue>,
        ) -> Result<(u32, HashMap<String, OwnedValue>), AccessErr> {
            self.calls.lock().unwrap().push(AccessCall {
                handle: handle.to_string(),
                app_id,
                parent_window,
                title,
                body,
                options,
            });
            if self.error {
                return Err(AccessErr::Failed("dialog failed".into()));
            }
            Ok((self.response, HashMap::new()))
        }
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

        #[zbus(name = "AddAppKey")]
        async fn add_app_key(
            &self,
            app_id: String,
            key: String,
            signature: String,
        ) -> Result<bool, IdErr> {
            if (app_id.as_str(), key.as_str(), signature.as_str()) == ("a.App", "aa", "bb") {
                Ok(true)
            } else {
                Err(IdErr::Failed("refused".into()))
            }
        }

        #[zbus(name = "RemoveAppKey")]
        async fn remove_app_key(&self, app_id: String) -> Result<bool, IdErr> {
            Ok(app_id == "a.App")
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

    fn backend_with_access(
        mode: &'static str,
        store: FakeStore,
        access: FakeAccess,
    ) -> (HostBackend, zbus::Connection) {
        let (server_end, client_end) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            zbus::block_on(
                zbus::connection::Builder::unix_stream(server_end)
                    .server(zbus::Guid::generate())
                    .p2p()
                    .serve_at(ID_PATH, FakeId { mode })
                    .serve_at(STORE_PATH, store)
                    .serve_at("/org/freedesktop/portal/desktop", access)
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

    fn fake_access(response: u32, error: bool) -> FakeAccess {
        FakeAccess {
            response,
            error,
            calls: Arc::new(Mutex::new(Vec::new())),
        }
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
        assert_eq!(run(b.grant("a.App", Grant::Identity)), Ok(None));
        run(b.set_grant("a.App", Grant::Identity, true)).unwrap();
        run(b.set_grant("b.App", Grant::Identity, false)).unwrap();
        assert_eq!(run(b.grant("a.App", Grant::Identity)), Ok(Some(true)));
        assert_eq!(run(b.grant("b.App", Grant::Identity)), Ok(Some(false)));
        assert_eq!(run(b.grant("c.App", Grant::Identity)), Ok(None));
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

    #[test]
    fn consent_maps_access_dialog_responses_and_sends_request_details() {
        let access = fake_access(0, false);
        let calls = access.calls.clone();
        let (b, _s) = backend_with_access("bound", FakeStore::default(), access);
        assert_eq!(
            run(b.consent("org.example.App", Grant::Identity)),
            Ok(Some(true))
        );
        assert_eq!(
            run(b.consent("org.example.App", Grant::Identity)),
            Ok(Some(true))
        );

        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_ne!(calls[0].handle, calls[1].handle);
        for call in calls.iter() {
            assert!(call
                .handle
                .starts_with("/org/freedesktop/portal/desktop/request/"));
            assert_eq!(call.app_id, "org.example.App");
            assert_eq!(call.parent_window, "");
            // The dialog shows its texts and not the app id argument, so a
            // text must say who is asking.
            assert!(call.title.contains("org.example.App"), "{}", call.title);
            for requested in ["account name", "picture", "public key"] {
                assert!(call.body.contains(requested), "{}", call.body);
            }
            for protected in ["password", "sign-in tokens"] {
                assert!(call.body.contains(protected), "{}", call.body);
            }
            assert_eq!(
                String::try_from(call.options["grant_label"].clone()).unwrap(),
                "Allow"
            );
            assert_eq!(
                String::try_from(call.options["deny_label"].clone()).unwrap(),
                "Deny"
            );
        }
    }

    #[test]
    fn consent_maps_deny_other_responses_and_bus_errors_to_no_verdict() {
        for (response, expected) in [(1, Some(false)), (2, None)] {
            let (b, _s) =
                backend_with_access("bound", FakeStore::default(), fake_access(response, false));
            assert_eq!(
                run(b.consent("org.example.App", Grant::Identity)),
                Ok(expected)
            );
        }

        let (b, _s) = backend_with_access("bound", FakeStore::default(), fake_access(0, true));
        assert_eq!(run(b.consent("org.example.App", Grant::Identity)), Ok(None));

        let (b, _s) = backend("bound", FakeStore::default());
        assert_eq!(run(b.consent("org.example.App", Grant::Identity)), Ok(None));
    }

    #[test]
    fn consent_controls_identity_access_and_remembers_deny() {
        let (b, _s) = backend_with_access("bound", FakeStore::default(), fake_access(0, false));
        let portal = crate::core::Portal::new(b);
        let caller = crate::caller::Caller::Flatpak("org.example.App".into());
        let identity = zbus::block_on(portal.get_identity(&caller)).unwrap();
        assert_eq!(identity["user-id"], "@a:example.org");

        let store = FakeStore::default();
        let rows = store.rows.clone();
        let (b, _s) = backend_with_access("bound", store.clone(), fake_access(1, false));
        let portal = crate::core::Portal::new(b);
        assert_eq!(
            zbus::block_on(portal.get_identity(&caller)),
            Err(PortalError::Denied)
        );
        assert_eq!(
            decode_grant(&rows.lock().unwrap()["org.example.App"]),
            Some(false)
        );
        assert_eq!(
            zbus::block_on(portal.get_identity(&caller)),
            Err(PortalError::Denied)
        );
        assert_eq!(
            decode_grant(&rows.lock().unwrap()["org.example.App"]),
            Some(false)
        );
    }

    #[derive(Clone, Default)]
    struct FakeOpenUri {
        error: bool,
        calls: Arc<Mutex<Vec<(String, String, usize)>>>,
    }

    #[zbus::interface(name = "org.freedesktop.portal.OpenURI")]
    impl FakeOpenUri {
        #[zbus(name = "OpenURI")]
        async fn open_uri(
            &self,
            parent_window: String,
            uri: String,
            options: HashMap<String, OwnedValue>,
        ) -> Result<zbus::OwnedObjectPath, AccessErr> {
            self.calls
                .lock()
                .unwrap()
                .push((parent_window, uri, options.len()));
            if self.error {
                return Err(AccessErr::Failed("no browser".into()));
            }
            Ok(
                zbus::OwnedObjectPath::try_from("/org/freedesktop/portal/desktop/request/1")
                    .unwrap(),
            )
        }
    }

    const AUTH_URL: &str = "https://auth.example.org/authorize?client_id=app&code_challenge=c";

    #[test]
    fn sign_in_opens_the_prefilled_url_once_granted_and_replies_with_nothing() {
        let open = FakeOpenUri::default();
        let store = FakeStore::default();
        let (b, server) = backend("bound", store.clone());
        zbus::block_on(server.object_server().at(DESKTOP_PATH, open.clone())).unwrap();
        let portal = crate::core::Portal::new(b);
        let app = crate::caller::Caller::Flatpak("org.example.App".into());

        // No grant and no dialog to ask with: the user's id goes nowhere.
        assert_eq!(
            zbus::block_on(portal.sign_in(&app, AUTH_URL, "")),
            Err(PortalError::Denied)
        );
        assert!(open.calls.lock().unwrap().is_empty());

        store
            .rows
            .lock()
            .unwrap()
            .insert("org.example.App".into(), encode_grant(true));
        let reply: Result<(), _> = zbus::block_on(portal.sign_in(&app, AUTH_URL, ""));
        assert_eq!(reply, Ok(()));
        let want = (
            String::new(),
            format!("{AUTH_URL}&login_hint=mxid%3A%40a%3Aexample.org"),
            0,
        );
        assert_eq!(*open.calls.lock().unwrap(), [want]);

        let host = crate::caller::Caller::Host;
        assert!(matches!(
            zbus::block_on(portal.sign_in(&host, AUTH_URL, "")),
            Err(PortalError::Failed(_))
        ));
        assert_eq!(open.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn sign_in_fails_when_the_browser_cannot_be_opened() {
        let app = crate::caller::Caller::Flatpak("org.example.App".into());
        for served in [true, false] {
            let (b, server) = backend("bound", FakeStore::default());
            if served {
                let open = FakeOpenUri {
                    error: true,
                    ..Default::default()
                };
                zbus::block_on(server.object_server().at(DESKTOP_PATH, open)).unwrap();
            }
            let portal = crate::core::Portal::new(b);
            assert!(matches!(
                zbus::block_on(portal.sign_in(&app, AUTH_URL, "@a:example.org")),
                Err(PortalError::Failed(_))
            ));
        }
    }

    #[test]
    fn publishing_a_key_has_its_own_dialog_and_grant() {
        let access = fake_access(0, false);
        let calls = access.calls.clone();
        let store = FakeStore::default();
        let (b, _s) = backend_with_access("bound", store, access);
        assert_eq!(
            run(b.consent("org.example.App", Grant::AppKey)),
            Ok(Some(true))
        );
        let calls = calls.lock().unwrap();
        assert!(calls[0].title.contains("org.example.App"));
        assert!(
            calls[0].title.contains("publish a key"),
            "{}",
            calls[0].title
        );
        for said in [
            "public key",
            "anyone can see",
            "private key stays",
            "remove",
        ] {
            assert!(calls[0].body.contains(said), "{}", calls[0].body);
        }
        assert_eq!(resource(Grant::Identity), "identity");
        assert_eq!(resource(Grant::AppKey), "app-key");
    }

    #[test]
    fn app_keys_go_to_identityd_under_the_callers_app_id() {
        let (b, _s) = backend("bound", FakeStore::default());
        assert_eq!(run(b.add_app_key("a.App", "aa", "bb")), Ok(true));
        assert_eq!(run(b.remove_app_key("a.App")), Ok(()));
        assert!(matches!(
            run(b.add_app_key("refused.App", "aa", "bb")),
            Err(PortalError::Failed(_))
        ));
    }
}
