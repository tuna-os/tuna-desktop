//! `org.freedesktop.impl.portal.SaveRestore`: app restore for applications
//! that reach the session through the save/restore portal (xdg-desktop-portal
//! PR 1818, as Ohio carries it), sandboxed ones included.
//!
//! It is a second way into the same relaunch store as `RegisterRestore`
//! ([`super::Manager`]). The frontend identifies the application; an
//! instance is held by the portal session's object path instead of a bus
//! name, and the frontend says through `Close2` whether the application
//! closed it or merely went away.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::object_server::SignalEmitter;
use zbus::{interface, ObjectServer, OwnedObjectPath, OwnedVariant, Variant};

use super::Restore;

/// Its own name: `org.freedesktop.impl.portal.desktop.tuna` is the shell's.
pub(super) const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.tuna.session";
pub(super) const PATH: &str = "/org/freedesktop/portal/desktop";

/// How long applications have to answer `SaveHint`: the portal's own limit.
pub(super) const SAVE_TIMEOUT: Duration = Duration::from_secs(3);

/// What an application registered through one portal session.
struct Registered {
    app_id: String,
    instance: String,
    /// `SaveHint`s it has not answered yet. It answers each one, once what
    /// it held at that time is written.
    unanswered: u32,
}

/// Registered applications by portal session handle.
type Sessions = Arc<Mutex<HashMap<String, Registered>>>;

/// Ask every registered application to save now.
pub(super) async fn request_saves(conn: &zbus::Connection) {
    let Ok(portal) = conn
        .object_server()
        .interface::<_, SaveRestorePortal>(PATH)
        .await
    else {
        return;
    };
    let handles = portal.get().await.ask();
    for handle in handles {
        let _ = SaveRestorePortal::save_hint(portal.signal_emitter(), &handle).await;
    }
}

/// Wait until every application asked has saved or left, at most `timeout`
/// in all.
pub(super) async fn saves_done(conn: &zbus::Connection, timeout: Duration) {
    let Ok(portal) = conn
        .object_server()
        .interface::<_, SaveRestorePortal>(PATH)
        .await
    else {
        return;
    };
    let deadline = Instant::now() + timeout;
    loop {
        let unsaved = portal.get().await.unsaved();
        if unsaved.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            eprintln!(
                "tuna-compositor: session manager: not waiting any longer for {} to save",
                unsaved.join(", ")
            );
            return;
        }
        async_io::Timer::after(Duration::from_millis(10)).await;
    }
}

pub(super) struct SaveRestorePortal {
    restore: Restore,
    sessions: Sessions,
}

impl SaveRestorePortal {
    pub(super) fn new(restore: Restore) -> Self {
        Self {
            restore,
            sessions: Sessions::default(),
        }
    }

    /// The handles of the registered applications, each now owing one more
    /// answer to `SaveHint`.
    fn ask(&self) -> Vec<OwnedObjectPath> {
        let Ok(mut sessions) = self.sessions.lock() else {
            return Vec::new();
        };
        sessions
            .iter_mut()
            .filter_map(|(handle, app)| {
                let handle = OwnedObjectPath::try_from(handle.as_str()).ok()?;
                app.unanswered += 1;
                Some(handle)
            })
            .collect()
    }

    /// The applications that still owe an answer.
    fn unsaved(&self) -> Vec<String> {
        self.sessions
            .lock()
            .map(|sessions| {
                sessions
                    .values()
                    .filter(|app| app.unanswered > 0)
                    .map(|app| app.app_id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn app_of(&self, handle: &str) -> Option<String> {
        Some(self.sessions.lock().ok()?.get(handle)?.app_id.clone())
    }
}

fn now_micros() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

#[interface(name = "org.freedesktop.impl.portal.SaveRestore")]
impl SaveRestorePortal {
    async fn register(
        &self,
        session_handle: OwnedObjectPath,
        app_id: &str,
        _options: HashMap<String, OwnedVariant>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> zbus::fdo::Result<HashMap<String, OwnedVariant>> {
        let refused = |why: String| zbus::fdo::Error::Failed(why);
        let handle = session_handle.as_str().to_owned();
        let has_desktop_file = (self.restore.has_desktop_file)(app_id);
        let (reason, instance, discard) = self
            .restore
            .change(|store| {
                let answer = store.register(
                    app_id,
                    &handle,
                    has_desktop_file,
                    now_micros(),
                    &mut crate::app_restore::fresh_instance_id,
                );
                let changed = answer.is_ok();
                (answer, changed)
            })
            .ok_or_else(|| refused("App restore is switched off".into()))?
            .map_err(|refusal| refused(format!("{app_id:?} cannot be restored: {refusal:?}")))?;
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.insert(
                handle.clone(),
                Registered {
                    app_id: app_id.to_owned(),
                    instance: instance.clone(),
                    unanswered: 0,
                },
            );
        }
        server
            .at(
                &session_handle,
                RestoreSession {
                    restore: self.restore.clone(),
                    sessions: self.sessions.clone(),
                    handle,
                },
            )
            .await?;
        eprintln!(
            "tuna-compositor: session manager: {app_id} registered with the portal as {instance} (reason {reason})"
        );
        let value = |value: Variant<'_>| value.try_into_owned().map_err(|e| refused(e.to_string()));
        Ok(HashMap::from([
            ("instance-id".to_owned(), value(Variant::from(instance))?),
            ("restore-reason".to_owned(), value(Variant::from(reason))?),
            (
                "discard-instance-ids".to_owned(),
                value(Variant::from(discard))?,
            ),
        ]))
    }

    async fn discarded_instance_ids(
        &self,
        session_handle: OwnedObjectPath,
        instance_ids: Vec<String>,
    ) {
        if let Some(app_id) = self.app_of(session_handle.as_str()) {
            self.restore
                .change(|store| ((), store.deleted(&app_id, &instance_ids)));
        }
    }

    /// The application has saved what it held at one `SaveHint`.
    async fn save_hint_response(&self, session_handle: OwnedObjectPath) {
        if let Ok(mut sessions) = self.sessions.lock() {
            if let Some(app) = sessions.get_mut(session_handle.as_str()) {
                app.unanswered = app.unanswered.saturating_sub(1);
            }
        }
    }

    #[zbus(signal)]
    async fn save_hint(
        emitter: &SignalEmitter<'_>,
        session_handle: &OwnedObjectPath,
    ) -> zbus::Result<()>;
}

/// The backend's side of one portal session.
struct RestoreSession {
    restore: Restore,
    sessions: Sessions,
    handle: String,
}

impl RestoreSession {
    /// Forget the session; `voluntary` if the application closed it, which
    /// is a clean quit.
    async fn end(&self, voluntary: bool, server: &ObjectServer) {
        let gone = self
            .sessions
            .lock()
            .ok()
            .and_then(|mut sessions| sessions.remove(&self.handle));
        if let Some(app) = gone {
            self.restore.change(|store| {
                let changed = if voluntary {
                    store.unregister(&app.app_id, &app.instance)
                } else {
                    store.vanished(&self.handle)
                };
                ((), changed)
            });
        }
        let _ = server
            .remove::<RestoreSession, _>(self.handle.as_str())
            .await;
    }
}

#[interface(name = "org.freedesktop.impl.portal.Session")]
impl RestoreSession {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        2
    }

    async fn close(&self, #[zbus(object_server)] server: &ObjectServer) {
        self.end(true, server).await;
    }

    async fn close2(
        &self,
        options: HashMap<String, OwnedVariant>,
        #[zbus(object_server)] server: &ObjectServer,
    ) {
        let voluntary = options
            .get("voluntary")
            .and_then(|value| bool::try_from(value).ok())
            .unwrap_or(false);
        self.end(voluntary, server).await;
    }
}
