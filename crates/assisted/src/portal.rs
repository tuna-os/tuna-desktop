//! The screen of an allowed session (ADR 0028, steps 3 and 4b-ii): the
//! ScreenCast portal is asked for one monitor, as an ordinary client, and the
//! request and the grant are withdrawn when the session ends. After the grant
//! the portal's PipeWire remote is opened, and it and the one stream's node are
//! handed to the caller as a [`Grant`]. [`pipewire_source`] reads that node on
//! that remote and nothing else.
//!
//! Each session asks on a bus connection of its own, which is closed when the
//! session ends. The portal drops what a client that left the bus had asked
//! for or been granted, so a reply that comes late cannot leave a grant open.
//!
//! The lock is read from `org.gnome.ScreenSaver`, which the shell serves: it
//! is active once the lock screen is shown. The screen is asked for only
//! while that can be read and says unlocked.

use std::collections::HashMap;
use std::future::{pending, Future};
use std::os::fd::{OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gstreamer as gst;
use n0_future::StreamExt;
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};
use zbus::fdo::{DBusProxy, NameOwnerChangedStream};
use zbus::proxy::{MethodFlags, SignalStream};
use zbus::{Connection, OwnedVariant, Proxy, Variant};

use crate::eis::{self, Monitor};
use crate::encoder::EncodeError;
use crate::input::InputSink;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SCREEN_CAST: &str = "org.freedesktop.portal.ScreenCast";
const REMOTE_DESKTOP: &str = "org.freedesktop.portal.RemoteDesktop";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";

const SAVER: &str = "org.gnome.ScreenSaver";
const SAVER_PATH: &str = "/org/gnome/ScreenSaver";

/// How long after a failure the lock state is tried again.
const LOCK_RETRY: Duration = Duration::from_millis(200);
/// How long the bus is given to connect, and the screen saver to say whether
/// it is active.
const LOCK_READ: Duration = Duration::from_secs(2);
/// How long each step of the withdrawal is given. Closing the connection
/// withdraws whatever a `Close` did not.
const CLOSE: Duration = Duration::from_millis(500);

// Why the screen side ends a session, as `SessionEnded` gives it.
const LOCKED: &str = "locked";
const NO_LOCK_STATE: &str = "no-lock-state";
const REFUSED_BY_PORTAL: &str = "portal";

/// What the portal granted.
pub(crate) struct Grant {
    /// The monitor's PipeWire node, on `remote`.
    pub(crate) node: u32,
    /// The connection to PipeWire the portal opened, closed when dropped.
    pub(crate) remote: OwnedFd,
}

/// A `pipewiresrc` that reads `node` on the portal's `remote`. The element
/// takes a copy of the descriptor, which the caller keeps open for as long as
/// the element runs and closes after. It is never left to connect by itself:
/// a `remote` of -1 would be the default PipeWire connection, and no
/// descriptor is negative.
pub(crate) fn pipewire_source(remote: RawFd, node: u32) -> Result<gst::Element, EncodeError> {
    let unavailable = |error: &dyn std::fmt::Display| EncodeError::Unavailable(error.to_string());
    gst::init().map_err(|error| unavailable(&error))?;
    if remote < 0 {
        return Err(EncodeError::Pipeline("no PipeWire remote".into()));
    }
    gst::ElementFactory::make("pipewiresrc")
        .property("fd", remote)
        .property("path", node.to_string())
        .property("do-timestamp", true)
        .build()
        .map_err(|error| unavailable(&error))
}

/// What has been asked for and may have to be closed.
#[derive(Default)]
struct Opened {
    /// The request that waits for its `Response`.
    request: Option<String>,
    session: Option<String>,
}

/// The screen of one host session, from the claim until `stop` is sent or
/// dropped. The portal is asked only once `allowed` is sent, and `granted` is
/// given what it grants, after `shared` is given the stream's place in the
/// layout, if the portal says it. When the session is to end, `ended` is told why.
pub(crate) async fn screen<C: Future<Output = zbus::Result<Connection>>>(
    connect: impl Fn() -> C,
    allowed: oneshot::Receiver<()>,
    granted: oneshot::Sender<Grant>,
    ended: oneshot::Sender<&'static str>,
    shared: Arc<OnceLock<Monitor>>,
    stop: oneshot::Receiver<()>,
) {
    let mut connection = None;
    let mut opened = Opened::default();
    let why = tokio::select! {
        biased;
        _ = stop => None,
        why = run(connect, allowed, granted, &shared, &mut connection, &mut opened) => Some(why),
    };
    // First, so that the session does not wait for the portal.
    if let Some(why) = why {
        let _ = ended.send(why);
    }
    if let Some(connection) = connection {
        close(connection, opened).await;
    }
}

/// Returns why the session is to end.
async fn run<C: Future<Output = zbus::Result<Connection>>>(
    connect: impl Fn() -> C,
    mut allowed: oneshot::Receiver<()>,
    granted: oneshot::Sender<Grant>,
    shared: &OnceLock<Monitor>,
    kept: &mut Option<Connection>,
    opened: &mut Opened,
) -> &'static str {
    // While the prompts are open, a lock ends the session. A state that
    // cannot be read matters only once the screen is to be asked for, so it
    // is tried again until then: the shell may start, or be restarted.
    let early = async {
        loop {
            if let Some(connection) = connected(&connect, kept).await {
                if let Ok(mut lock) = Lock::watch(&connection).await {
                    if lock.ended().await == LOCKED {
                        return LOCKED;
                    }
                }
            }
            sleep(LOCK_RETRY).await;
        }
    };
    tokio::select! {
        biased;
        why = early => return why,
        answer = &mut allowed => if answer.is_err() {
            return pending().await;
        },
    }
    let Some(connection) = connected(&connect, kept).await else {
        return NO_LOCK_STATE;
    };
    // Read again: what was seen above may be old.
    let Ok(mut lock) = Lock::watch(&connection).await else {
        return NO_LOCK_STATE;
    };
    tokio::select! {
        // The lock first: with the screen locked, nothing is asked.
        biased;
        why = lock.ended() => why,
        _ = share(&connection, opened, granted, shared) => REFUSED_BY_PORTAL,
    }
}

/// The session's bus connection, made now if there is none yet.
async fn connected<C: Future<Output = zbus::Result<Connection>>>(
    connect: &impl Fn() -> C,
    kept: &mut Option<Connection>,
) -> Option<Connection> {
    if kept.is_none() {
        *kept = timeout(LOCK_READ, connect()).await.ok()?.ok();
    }
    kept.clone()
}

/// The lock state, followed.
struct Lock {
    active: bool,
    changes: SignalStream<'static>,
    owners: NameOwnerChangedStream,
}

impl Lock {
    /// Fails when the state cannot be read.
    async fn watch(connection: &Connection) -> zbus::Result<Self> {
        let read = async {
            let saver: Proxy<'static> = Proxy::new(connection, SAVER, SAVER_PATH, SAVER).await?;
            let bus = DBusProxy::new(connection).await?;
            // Both before the read, so that no change falls in between.
            let changes = saver.receive_signal("ActiveChanged").await?;
            let owners = bus
                .receive_name_owner_changed_with_args(&[(0, SAVER)])
                .await?;
            // Not started by this: with no shell there is no state to read.
            let active: Option<bool> = saver
                .call_with_flags("GetActive", MethodFlags::NO_AUTO_START, &())
                .await?;
            Ok(Self {
                active: active.ok_or(zbus::Error::InvalidReply)?,
                changes,
                owners,
            })
        };
        timeout(LOCK_READ, read)
            .await
            .unwrap_or(Err(zbus::Error::InvalidReply))
    }

    /// Returns once the screen is locked, or that can no longer be read.
    async fn ended(&mut self) -> &'static str {
        while !self.active {
            tokio::select! {
                changed = self.changes.next() => match changed {
                    Some(message) => match message.body().deserialize::<bool>() {
                        Ok(active) => self.active = active,
                        Err(_) => return NO_LOCK_STATE,
                    },
                    None => return NO_LOCK_STATE,
                },
                _ = self.owners.next() => return NO_LOCK_STATE,
            }
        }
        LOCKED
    }
}

/// The paths the portal will use for this connection's handle tokens, known
/// before it replies.
fn path(connection: &Connection, kind: &str, token: &str) -> zbus::Result<String> {
    let name = connection.unique_name().ok_or(zbus::Error::InvalidReply)?;
    let sender = name.as_str().trim_start_matches(':').replace('.', "_");
    Ok(format!("{PORTAL_PATH}/{kind}/{sender}/{token}"))
}

fn options(token: &str) -> HashMap<&'static str, Variant<'_>> {
    HashMap::from([("handle_token", Variant::from(token))])
}

/// Makes one portal request, and returns its results if it was granted.
async fn request<B>(
    connection: &Connection,
    opened: &mut Opened,
    interface: &str,
    method: &str,
    token: &str,
    body: &B,
) -> zbus::Result<HashMap<String, OwnedVariant>>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let at = path(connection, "request", token)?;
    let proxy: Proxy<'_> = Proxy::new(connection, PORTAL, at.clone(), REQUEST).await?;
    // Before the call, so that the answer cannot be missed.
    let mut responses = proxy.receive_signal("Response").await?;
    opened.request = Some(at);
    connection
        .call_method(Some(PORTAL), PORTAL_PATH, Some(interface), method, body)
        .await?;
    let response = responses.next().await.ok_or(zbus::Error::InvalidReply)?;
    opened.request = None;
    let (code, results): (u32, HashMap<String, OwnedVariant>) = response.body().deserialize()?;
    if code == 0 {
        Ok(results)
    } else {
        Err(zbus::Error::Failure(format!("{method}: response {code}")))
    }
}

/// Watches `Session.Closed` and `org.freedesktop.portal.Desktop` owner loss on
/// a portal session's bus connection.
struct SessionWatch {
    closed: SignalStream<'static>,
    owners: NameOwnerChangedStream,
}

impl SessionWatch {
    async fn new(connection: &Connection, session: &str) -> zbus::Result<Self> {
        let proxy: Proxy<'_> = Proxy::new(connection, PORTAL, session.to_owned(), SESSION).await?;
        let closed = proxy.receive_signal("Closed").await?;
        let bus = DBusProxy::new(connection).await?;
        let owners = bus
            .receive_name_owner_changed_with_args(&[(0, PORTAL)])
            .await?;
        Ok(Self { closed, owners })
    }

    async fn lost(&mut self) {
        loop {
            tokio::select! {
                _ = self.closed.next() => break,
                change = self.owners.next() => match change {
                    Some(change) => {
                        // The portal frontend leaving or being replaced takes
                        // the session with it. First start does not.
                        if change.args().map_or(true, |args| args.old_owner().is_some()) {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
    }
}

async fn create_session<'a>(
    connection: &Connection,
    opened: &mut Opened,
    interface: &str,
    session: &'a str,
) -> zbus::Result<zbus::ObjectPath<'a>> {
    opened.session = Some(session.to_owned());
    let mut create = options("tuna_create");
    create.insert("session_handle_token", Variant::from("tuna_session"));
    let results = request(
        connection,
        opened,
        interface,
        "CreateSession",
        "tuna_create",
        &(create,),
    )
    .await?;
    let given = results
        .get("session_handle")
        .and_then(|handle| <&str>::try_from(&**handle).ok());
    if given != Some(session) {
        return Err(zbus::Error::InvalidReply);
    }
    zbus::ObjectPath::try_from(session)
}

/// The node of the one monitor `Start` granted, and its place in the layout
/// if the stream says it. Anything else is refused. A stream that does not say
/// what it is was still asked for as a monitor.
fn monitor(results: &HashMap<String, OwnedVariant>) -> zbus::Result<(u32, Option<Monitor>)> {
    let streams = results.get("streams").ok_or(zbus::Error::InvalidReply)?;
    let streams = <Vec<(u32, HashMap<String, OwnedVariant>)>>::try_from(streams.try_clone()?)?;
    let [(node, stream)] = streams.as_slice() else {
        return Err(zbus::Error::InvalidReply);
    };
    match stream.get("source_type").map(|kind| u32::try_from(&**kind)) {
        None | Some(Ok(1)) => {
            let pair = |key| {
                let value = stream.get(key)?.try_clone().ok()?;
                <(i32, i32)>::try_from(value).ok()
            };
            let place = pair("position")
                .zip(pair("size"))
                .map(|(position, size)| Monitor { position, size });
            Ok((*node, place))
        }
        _ => Err(zbus::Error::InvalidReply),
    }
}

/// Asks for the screen, and holds it until the portal takes it away. It
/// returns only then, or when the portal did not grant it.
async fn share(
    connection: &Connection,
    opened: &mut Opened,
    granted: oneshot::Sender<Grant>,
    shared: &OnceLock<Monitor>,
) -> zbus::Result<()> {
    let session = path(connection, "session", "tuna_session")?;
    let mut watch = SessionWatch::new(connection, &session).await?;
    let held = async {
        let handle = create_session(connection, opened, SCREEN_CAST, &session).await?;
        let mut select = options("tuna_select");
        // One monitor, with the cursor in the picture, and nothing kept: no
        // restore token is given or asked for, so every session asks again.
        select.insert("types", Variant::from(1u32));
        select.insert("multiple", Variant::from(false));
        select.insert("cursor_mode", Variant::from(2u32));
        select.insert("persist_mode", Variant::from(0u32));
        request(
            connection,
            opened,
            SCREEN_CAST,
            "SelectSources",
            "tuna_select",
            &(&handle, select),
        )
        .await?;
        let start = (&handle, "", options("tuna_start"));
        let results = request(
            connection,
            opened,
            SCREEN_CAST,
            "Start",
            "tuna_start",
            &start,
        )
        .await?;
        let (node, place) = monitor(&results)?;
        if let Some(place) = place {
            let _ = shared.set(place);
        }
        // Not a request: its reply is the descriptor.
        let remote = {
            let options = HashMap::<&str, Variant<'_>>::new();
            let reply = connection
                .call_method(
                    Some(PORTAL),
                    PORTAL_PATH,
                    Some(SCREEN_CAST),
                    "OpenPipeWireRemote",
                    &(&handle, options),
                )
                .await?;
            let remote: zbus::OwnedFd = reply.body().deserialize()?;
            OwnedFd::from(remote)
        };
        // With no receiver, the descriptor is closed here.
        let _ = granted.send(Grant { node, remote });
        pending::<zbus::Result<()>>().await
    };
    tokio::select! {
        biased;
        () = watch.lost() => Ok(()),
        result = held => result,
    }
}

/// Separate RemoteDesktop portal session for control without a linked
/// ScreenCast stream (ADR 0030, steps 2a and 3). Runs on its own bus
/// connection and asks only for keyboard and pointer (`types: 3`,
/// `persist_mode: 0`). Once `Start` succeeds it calls `ConnectToEIS`, and sends
/// `granted` the sink that writes to it, with the pointer kept on `monitor`. It
/// sends `ended` if the portal closes the session or leaves the bus, or the EIS
/// connection is lost.
pub(crate) async fn remote_desktop<C: Future<Output = zbus::Result<Connection>>>(
    connect: impl Fn() -> C,
    monitor: Option<Monitor>,
    granted: oneshot::Sender<Box<dyn InputSink>>,
    ended: oneshot::Sender<()>,
    stop: oneshot::Receiver<()>,
) {
    let mut connection = None;
    let mut opened = Opened::default();
    let lost = tokio::select! {
        biased;
        _ = stop => false,
        () = async {
            if let Some(connection) = connected(&connect, &mut connection).await {
                let _ = remote(&connection, &mut opened, monitor, granted).await;
            }
        } => true,
    };
    if lost {
        let _ = ended.send(());
    }
    if let Some(connection) = connection {
        close(connection, opened).await;
    }
}

/// `Start` must report that both keyboard and pointer were granted.
fn devices_granted(results: &HashMap<String, OwnedVariant>) -> zbus::Result<()> {
    let devices = results.get("devices").map(|value| u32::try_from(&**value));
    match devices {
        Some(Ok(granted)) if granted & 3 == 3 => Ok(()),
        _ => Err(zbus::Error::InvalidReply),
    }
}

async fn remote(
    connection: &Connection,
    opened: &mut Opened,
    monitor: Option<Monitor>,
    granted: oneshot::Sender<Box<dyn InputSink>>,
) -> zbus::Result<()> {
    let session = path(connection, "session", "tuna_session")?;
    let mut watch = SessionWatch::new(connection, &session).await?;
    let held = async {
        let handle = create_session(connection, opened, REMOTE_DESKTOP, &session).await?;
        let mut select = options("tuna_devices");
        // Keyboard and pointer, and nothing kept: no restore token.
        select.insert("types", Variant::from(3u32));
        select.insert("persist_mode", Variant::from(0u32));
        request(
            connection,
            opened,
            REMOTE_DESKTOP,
            "SelectDevices",
            "tuna_devices",
            &(&handle, select),
        )
        .await?;
        let start = (&handle, "", options("tuna_start"));
        let results = request(
            connection,
            opened,
            REMOTE_DESKTOP,
            "Start",
            "tuna_start",
            &start,
        )
        .await?;
        devices_granted(&results)?;
        // Not a request: its reply is the socket.
        let options = HashMap::<&str, Variant<'_>>::new();
        let reply = connection
            .call_method(
                Some(PORTAL),
                PORTAL_PATH,
                Some(REMOTE_DESKTOP),
                "ConnectToEIS",
                &(&handle, options),
            )
            .await?;
        let socket: zbus::OwnedFd = reply.body().deserialize()?;
        let socket = UnixStream::from(OwnedFd::from(socket));
        let _ = eis::run(socket, connection, monitor, granted).await;
        Ok(())
    };
    tokio::select! {
        biased;
        () = watch.lost() => Ok(()),
        result = held => result,
    }
}

/// Closes the pending request and the session, then leaves the bus.
async fn close(connection: Connection, opened: Opened) {
    let pending = opened.request.map(|path| (path, REQUEST));
    let session = opened.session.map(|path| (path, SESSION));
    for (path, interface) in pending.into_iter().chain(session) {
        let call =
            connection.call_method(Some(PORTAL), path.as_str(), Some(interface), "Close", &());
        // It may be gone already.
        let _ = timeout(CLOSE, call).await;
    }
    let _ = timeout(CLOSE, connection.close()).await;
}

#[cfg(test)]
mod tests {
    use gst::prelude::*;

    use super::*;

    #[test]
    fn the_source_reads_only_the_given_remote_and_node() {
        // Never the default connection, which -1 would mean to `pipewiresrc`.
        assert!(matches!(
            pipewire_source(-1, 42),
            Err(EncodeError::Pipeline(_))
        ));
        match pipewire_source(100, 42) {
            Ok(source) => {
                assert_eq!(source.property::<i32>("fd"), 100);
                assert_eq!(
                    source.property::<Option<String>>("path").as_deref(),
                    Some("42")
                );
            }
            // Without the PipeWire plugin, the session ends with `no-video`.
            Err(error) => assert!(matches!(error, EncodeError::Unavailable(_)), "{error}"),
        }
    }

    #[test]
    fn remote_desktop_requires_reported_keyboard_and_pointer() {
        let empty = HashMap::new();
        assert!(devices_granted(&empty).is_err());
        let mistyped = HashMap::from([(
            "devices".to_owned(),
            OwnedVariant::try_from(Variant::from("3")).unwrap(),
        )]);
        assert!(devices_granted(&mistyped).is_err());
        for ok in [3u32, 7u32] {
            let results = HashMap::from([(
                "devices".to_owned(),
                OwnedVariant::try_from(Variant::from(ok)).unwrap(),
            )]);
            assert!(devices_granted(&results).is_ok(), "{ok}");
        }
        for bad in [0u32, 1u32, 2u32, 4u32] {
            let results = HashMap::from([(
                "devices".to_owned(),
                OwnedVariant::try_from(Variant::from(bad)).unwrap(),
            )]);
            assert!(devices_granted(&results).is_err(), "{bad}");
        }
    }
}
