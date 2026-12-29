//! The bus interface over [`crate::core::Portal`].

use std::collections::HashMap;
use std::path::Path;

use zbus::fdo;
use zbus::message::Header;
use zbus::Variant as Value;

use crate::caller::{identify, Caller};
use crate::core::{Backend, Portal, PortalError};

pub const BUS_NAME: &str = "org.tunaos.portal.Accounts";
pub const OBJECT_PATH: &str = "/org/tunaos/portal/Accounts";
pub const INTERFACE: &str = "org.tunaos.portal.Accounts";

pub struct Accounts<B> {
    portal: Portal<B>,
}

impl<B: Backend> Accounts<B> {
    pub fn new(backend: B) -> Self {
        Self {
            portal: Portal::new(backend),
        }
    }
}

/// Waits until `conn`'s bus goes away, which ends the service: nobody is left
/// to call it, and a portal that outlived its session would keep whatever it
/// inherited open (#1881).
pub async fn until_bus_closes(conn: &zbus::Connection) {
    conn.closed().await;
}

fn to_fdo(e: PortalError) -> fdo::Error {
    match e {
        PortalError::Denied => fdo::Error::AccessDenied(e.to_string()),
        other => fdo::Error::Failed(other.to_string()),
    }
}

async fn caller_of(conn: &zbus::Connection, header: &Header<'_>) -> fdo::Result<Caller> {
    let sender = header
        .sender()
        .ok_or_else(|| fdo::Error::Failed("the call has no sender".into()))?;
    let pid = fdo::DBusProxy::new(conn)
        .await?
        .get_connection_unix_process_id(sender.clone().into())
        .await?;
    identify(Path::new("/proc"), pid).map_err(fdo::Error::Failed)
}

#[zbus::interface(name = "org.tunaos.portal.Accounts")]
impl<B: Backend> Accounts<B> {
    #[zbus(name = "GetIdentity")]
    async fn get_identity(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<HashMap<String, Value<'static>>> {
        let caller = caller_of(conn, &header).await?;
        let reply = self.portal.get_identity(&caller).await.map_err(to_fdo)?;
        Ok(reply
            .into_iter()
            .map(|(k, v)| (k.to_owned(), Value::from(v)))
            .collect())
    }

    #[zbus(name = "ResolveCollaborators")]
    async fn resolve_collaborators(
        &self,
        queries: Vec<String>,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<Vec<(String, String, bool)>> {
        let caller = caller_of(conn, &header).await?;
        self.portal
            .resolve_collaborators(&caller, &queries)
            .await
            .map_err(to_fdo)
    }

    #[zbus(name = "AddAppKey")]
    async fn add_app_key(
        &self,
        p2panda_key: String,
        signature: String,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<bool> {
        let caller = caller_of(conn, &header).await?;
        self.portal
            .add_app_key(&caller, &p2panda_key, &signature)
            .await
            .map_err(to_fdo)
    }

    #[zbus(name = "RemoveAppKey")]
    async fn remove_app_key(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        let caller = caller_of(conn, &header).await?;
        self.portal.remove_app_key(&caller).await.map_err(to_fdo)
    }

    #[zbus(name = "SignIn")]
    async fn sign_in(
        &self,
        authorization_url: String,
        hint: String,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        let caller = caller_of(conn, &header).await?;
        self.portal
            .sign_in(&caller, &authorization_url, &hint)
            .await
            .map_err(to_fdo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tests::Fake;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;
    use zbus::connection::Builder;
    use zbus::object_server::Interface;

    #[test]
    fn the_service_ends_when_its_bus_closes_and_not_before() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let (portal, bus) = futures_lite::future::block_on(futures_lite::future::try_zip(
            Builder::unix_stream(ours)
                .p2p()
                .serve_at(OBJECT_PATH, Accounts::new(Fake::default()))
                .build(),
            Builder::unix_stream(theirs)
                .server(zbus::Guid::generate())
                .p2p()
                .build(),
        ))
        .unwrap();
        // Waits on its own thread, so a wait that never ends fails the test
        // instead of hanging it.
        let (ended, end) = channel();
        std::thread::spawn(move || {
            futures_lite::future::block_on(until_bus_closes(&portal));
            let _ = ended.send(());
        });
        assert_eq!(
            end.recv_timeout(Duration::from_millis(300)),
            Err(RecvTimeoutError::Timeout),
            "the service ended while its bus was connected"
        );
        drop(bus);
        assert_eq!(
            end.recv_timeout(Duration::from_secs(10)),
            Ok(()),
            "the service outlived its bus"
        );
    }

    #[test]
    fn sign_in_takes_a_url_and_a_hint_and_returns_nothing() {
        let mut xml = String::new();
        Accounts::new(Fake::default()).introspect_to_writer(&mut xml, 0);
        let method = xml
            .split("<method name=\"SignIn\">")
            .nth(1)
            .and_then(|m| m.split("</method>").next())
            .unwrap();
        let args: Vec<_> = method.matches("<arg ").collect();
        assert_eq!(args.len(), 2, "{method}");
        assert!(method.contains("name=\"authorization_url\" type=\"s\""));
        assert!(method.contains("name=\"hint\" type=\"s\""));
        assert!(!method.contains("direction=\"out\""), "{method}");
    }
}
