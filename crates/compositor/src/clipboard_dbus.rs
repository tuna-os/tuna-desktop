//! `org.tuna.Shell.ClipboardHistory1` D-Bus client API (#1651,
//! `docs/design/clipboard-history.md`).
//!
//! Serves the compositor-owned clipboard history over the session bus
//! with caller identification (`.flatpak-info` or systemd
//! `app-*.scope`), `read-clipboard-history` grants backed by
//! `org.tuna.shell.launcher` `clipboard-history-allowed-clients` /
//! `clipboard-history-denied-clients`, a
//! per-client rate limit (20 calls/s), and compositor-sent `Paste`.
//!
//! Sensitive items, the live clipboard outside history, and anything
//! while locked or disabled are never exposed.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{interface, Connection, OwnedVariant, Variant};

use crate::clipboard_history::{DbusClipItem, Settings, MAX_ENTRY_BYTES};

pub const NAME: &str = "org.tuna.Shell.ClipboardHistory";
pub const PATH: &str = "/org/tuna/Shell/ClipboardHistory";
pub const INTERFACE: &str = "org.tuna.Shell.ClipboardHistory1";

pub const RATE_LIMIT_PER_SEC: usize = 20;
const RATE_WINDOW: Duration = Duration::from_secs(1);
const MAX_RATE_CLIENTS: usize = 256;
const MAX_CONSENT_QUEUE: usize = 16;
const LOOP_TIMEOUT: Duration = Duration::from_secs(5);
const IDENTITY_TIMEOUT: Duration = Duration::from_millis(500);

/// Typed domain error mapped onto `org.tuna.Shell.ClipboardHistory.Error.*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RpcError {
    NotAllowed,
    Disabled,
    Locked,
    NotFound,
    TooBusy,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.tuna.Shell.ClipboardHistory.Error")]
pub enum ClipboardDbusError {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotAllowed(String),
    Disabled(String),
    Locked(String),
    NotFound(String),
    TooBusy(String),
}

impl From<RpcError> for ClipboardDbusError {
    fn from(error: RpcError) -> Self {
        match error {
            RpcError::NotAllowed => {
                Self::NotAllowed("read-clipboard-history grant required".into())
            }
            RpcError::Disabled => Self::Disabled("clipboard history is off".into()),
            RpcError::Locked => Self::Locked("session is locked".into()),
            RpcError::NotFound => Self::NotFound("no such clipboard history entry or type".into()),
            RpcError::TooBusy => Self::TooBusy("rate limit exceeded".into()),
        }
    }
}

/// D-Bus wire item `(tsxsa{sv})`.
pub(crate) type WireClipItem = (u64, String, i64, String, HashMap<String, OwnedVariant>);

fn to_wire_item(item: DbusClipItem) -> WireClipItem {
    let mut extras = HashMap::new();
    if let Ok(mime) = OwnedVariant::try_from(Variant::from(item.mime_type)) {
        extras.insert("mime-type".to_owned(), mime);
    }
    if let Ok(size) = OwnedVariant::try_from(Variant::from(item.size)) {
        extras.insert("size".to_owned(), size);
    }
    (
        item.id,
        item.kind.to_owned(),
        item.copied_at,
        item.preview,
        extras,
    )
}

enum Slot<T> {
    Empty(Option<Waker>),
    Ready(T),
    Closed,
}

pub(crate) struct OneshotSender<T> {
    slot: Arc<Mutex<Slot<T>>>,
    sent: bool,
}

impl<T> OneshotSender<T> {
    pub(crate) fn send(mut self, value: T) {
        self.sent = true;
        let waker = {
            let mut guard = self
                .slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match std::mem::replace(&mut *guard, Slot::Ready(value)) {
                Slot::Empty(waker) => waker,
                _ => None,
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Drop for OneshotSender<T> {
    fn drop(&mut self) {
        if self.sent {
            return;
        }
        let waker = {
            let mut guard = self
                .slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(*guard, Slot::Empty(_)) {
                match std::mem::replace(&mut *guard, Slot::Closed) {
                    Slot::Empty(waker) => waker,
                    _ => None,
                }
            } else {
                None
            }
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

pub(crate) struct OneshotReceiver<T>(Arc<Mutex<Slot<T>>>);

impl<T> Future for OneshotReceiver<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match std::mem::replace(&mut *guard, Slot::Empty(None)) {
            Slot::Ready(value) => Poll::Ready(Some(value)),
            Slot::Closed => {
                *guard = Slot::Closed;
                Poll::Ready(None)
            }
            Slot::Empty(_) => {
                *guard = Slot::Empty(Some(cx.waker().clone()));
                Poll::Pending
            }
        }
    }
}

pub(crate) fn oneshot<T>() -> (OneshotSender<T>, OneshotReceiver<T>) {
    let slot = Arc::new(Mutex::new(Slot::Empty(None)));
    (
        OneshotSender {
            slot: slot.clone(),
            sent: false,
        },
        OneshotReceiver(slot),
    )
}

/// Call kind routed from D-Bus to the compositor event loop.
pub(crate) enum Method {
    List {
        offset: u32,
        limit: u32,
        reply: OneshotSender<Result<Vec<DbusClipItem>, RpcError>>,
    },
    Get {
        id: u64,
        mime_type: String,
        reply: OneshotSender<Result<Vec<u8>, RpcError>>,
    },
    Select {
        id: u64,
        reply: OneshotSender<Result<(), RpcError>>,
    },
    Paste {
        id: u64,
        shift_app_ids: Vec<String>,
        reply: OneshotSender<Result<(), RpcError>>,
    },
    Delete {
        id: u64,
        reply: OneshotSender<Result<(), RpcError>>,
    },
    Clear {
        reply: OneshotSender<Result<(), RpcError>>,
    },
}

/// Authenticated D-Bus caller identity paired with the requested operation.
pub(crate) struct Request {
    pub app_id: Option<String>,
    pub pid: Option<u32>,
    pub method: Method,
}

/// Per-client sliding 1-second rate limiter (`20 calls/s`).
#[derive(Default)]
pub(crate) struct RateLimiter {
    clients: HashMap<String, VecDeque<Instant>>,
}

impl RateLimiter {
    pub(crate) fn allow(&mut self, client: &str, now: Instant) -> bool {
        let cutoff = now.checked_sub(RATE_WINDOW);
        let prune_client = |times: &mut VecDeque<Instant>| {
            if let Some(cutoff) = cutoff {
                while times.front().is_some_and(|t| *t <= cutoff) {
                    times.pop_front();
                }
            }
        };
        if !self.clients.contains_key(client) && self.clients.len() >= MAX_RATE_CLIENTS {
            self.clients.retain(|_, times| {
                prune_client(times);
                !times.is_empty()
            });
            if self.clients.len() >= MAX_RATE_CLIENTS {
                if let Some(oldest_key) = self
                    .clients
                    .iter()
                    .min_by_key(|(_, times)| times.back().copied())
                    .map(|(k, _)| k.clone())
                {
                    self.clients.remove(&oldest_key);
                }
            }
        }
        let times = self.clients.entry(client.to_owned()).or_default();
        prune_client(times);
        if times.len() >= RATE_LIMIT_PER_SEC {
            return false;
        }
        times.push_back(now);
        true
    }
}

/// `read-clipboard-history` grants and single-flight consent prompt state.
#[derive(Default)]
pub(crate) struct ClipboardGrants {
    allowed: HashSet<String>,
    denied: HashSet<String>,
    pending: Option<(u64, String)>,
    queue: VecDeque<String>,
    next_id: u64,
    dirty: bool,
}

impl ClipboardGrants {
    pub(crate) fn set_clients(&mut self, allowed: Vec<String>, denied: Vec<String>) {
        let next_allowed: HashSet<String> = allowed.into_iter().filter(|s| !s.is_empty()).collect();
        let next_denied: HashSet<String> = denied
            .into_iter()
            .filter(|s| !s.is_empty() && !next_allowed.contains(s))
            .collect();
        self.allowed = next_allowed;
        self.denied = next_denied;
        self.queue
            .retain(|app| !self.allowed.contains(app) && !self.denied.contains(app));
        if let Some((_, app)) = &self.pending {
            if self.allowed.contains(app) || self.denied.contains(app) {
                self.pending = None;
                self.advance_queue();
                self.dirty = true;
            }
        }
    }

    pub(crate) fn set_locked(&mut self, locked: bool) {
        if locked {
            self.queue.clear();
            if self.pending.take().is_some() {
                self.dirty = true;
            }
        }
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        if !enabled {
            self.queue.clear();
            if self.pending.take().is_some() {
                self.dirty = true;
            }
        }
    }

    /// Check caller identity, grants, lock, and enabled state.
    ///
    /// An unknown app id fails with `NotAllowed` and queues a consent
    /// prompt (when unlocked and history is on).
    pub(crate) fn authorize(
        &mut self,
        app_id: Option<&str>,
        locked: bool,
        enabled: bool,
    ) -> Result<(), RpcError> {
        let Some(app_id) = app_id.filter(|id| !id.is_empty()) else {
            return Err(RpcError::NotAllowed);
        };
        if self.denied.contains(app_id) {
            return Err(RpcError::NotAllowed);
        }
        if !self.allowed.contains(app_id) {
            if !locked && enabled {
                self.request_consent(app_id);
            }
            return Err(RpcError::NotAllowed);
        }
        if locked {
            return Err(RpcError::Locked);
        }
        if !enabled {
            return Err(RpcError::Disabled);
        }
        Ok(())
    }

    fn request_consent(&mut self, app_id: &str) {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, current)| current == app_id)
            || self.queue.iter().any(|queued| queued == app_id)
        {
            return;
        }
        if self.pending.is_none() {
            self.next_id += 1;
            self.pending = Some((self.next_id, app_id.to_owned()));
            self.dirty = true;
        } else if self.queue.len() < MAX_CONSENT_QUEUE {
            self.queue.push_back(app_id.to_owned());
        }
    }

    fn advance_queue(&mut self) {
        while self.pending.is_none() {
            let Some(next) = self.queue.pop_front() else {
                break;
            };
            if !self.allowed.contains(&next) && !self.denied.contains(&next) {
                self.next_id += 1;
                self.pending = Some((self.next_id, next));
            }
        }
    }

    /// Apply the user's Allow/Deny decision from the trusted shell
    /// (`None`: closed unanswered, which records nothing). The shell has
    /// already saved the verdict to GSettings and re-sends the lists; this
    /// only spares the app a second prompt in between.
    pub(crate) fn answer_consent(&mut self, request: u64, allow: Option<bool>, locked: bool) {
        if locked || !self.pending.as_ref().is_some_and(|(id, _)| *id == request) {
            return;
        }
        let (_, app_id) = self.pending.take().expect("checked pending");
        match allow {
            Some(true) => {
                self.denied.remove(&app_id);
                self.allowed.insert(app_id);
            }
            Some(false) => {
                self.allowed.remove(&app_id);
                self.denied.insert(app_id);
            }
            None => {}
        }
        self.advance_queue();
        self.dirty = true;
    }

    pub(crate) fn take_consent_update(&mut self) -> Option<Option<(u64, String)>> {
        std::mem::take(&mut self.dirty).then(|| self.pending.clone())
    }
}

/// A test's stand-in for caller discovery: sender to `(app_id, pid)`.
#[cfg(test)]
pub(crate) type MockLookup = Arc<dyn Fn(&str) -> (Option<String>, Option<u32>) + Send + Sync>;

/// How D-Bus callers are resolved to `(app_id, pid)`.
#[derive(Clone)]
pub(crate) enum CallerLookup {
    Real,
    #[cfg(test)]
    Mock(MockLookup),
}

impl CallerLookup {
    async fn resolve(&self, conn: &Connection, sender: &str) -> (Option<String>, Option<u32>) {
        match self {
            Self::Real => resolve_real_caller(conn, sender).await,
            #[cfg(test)]
            Self::Mock(f) => f(sender),
        }
    }
}

async fn resolve_real_caller(conn: &Connection, sender: &str) -> (Option<String>, Option<u32>) {
    let Ok(unique) = zbus::names::UniqueName::try_from(sender) else {
        return (None, None);
    };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(conn).await else {
        return (None, None);
    };
    let Ok(credentials) = dbus.get_connection_credentials(unique.into()).await else {
        return (None, None);
    };
    if credentials.unix_user_id() != Some(rustix::process::geteuid().as_raw()) {
        return (None, None);
    }
    let pid = credentials.process_id().filter(|pid| *pid != 0);
    let cell = crate::sandbox_identity::discover_app_id_async(Arc::new(credentials));
    let deadline = Instant::now() + IDENTITY_TIMEOUT;
    loop {
        if let Some(id) = cell.get() {
            return (id.clone(), pid);
        }
        if Instant::now() >= deadline {
            return (None, pid);
        }
        async_io::Timer::after(Duration::from_millis(1)).await;
    }
}

#[derive(Clone)]
struct SharedProps {
    enabled: Arc<AtomicBool>,
    max_items: Arc<AtomicU32>,
    max_age: Arc<AtomicU32>,
}

impl Default for SharedProps {
    fn default() -> Self {
        let defaults = Settings::default();
        Self {
            enabled: Arc::new(AtomicBool::new(defaults.enabled)),
            max_items: Arc::new(AtomicU32::new(defaults.max_items as u32)),
            max_age: Arc::new(AtomicU32::new(
                defaults
                    .max_age
                    .map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX)),
            )),
        }
    }
}

struct Service {
    props: SharedProps,
    to_loop: calloop::channel::Sender<Request>,
    rate_limiter: Mutex<RateLimiter>,
    lookup: CallerLookup,
}

impl Service {
    async fn dispatch<T>(
        &self,
        conn: &Connection,
        header: &Header<'_>,
        build: impl FnOnce(OneshotSender<Result<T, RpcError>>) -> Method,
    ) -> Result<T, ClipboardDbusError> {
        let sender = header
            .sender()
            .map(|s| s.as_str().to_owned())
            .ok_or(RpcError::NotAllowed)?;
        {
            let mut limiter = self
                .rate_limiter
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !limiter.allow(&sender, Instant::now()) {
                return Err(RpcError::TooBusy.into());
            }
        }
        let (app_id, pid) = self.lookup.resolve(conn, &sender).await;
        let (tx, rx) = oneshot();
        let request = Request {
            app_id,
            pid,
            method: build(tx),
        };
        if self.to_loop.send(request).is_err() {
            return Err(ClipboardDbusError::Disabled(
                "compositor unavailable".into(),
            ));
        }
        let result = futures_lite::future::or(async { Some(rx.await) }, async {
            async_io::Timer::after(LOOP_TIMEOUT).await;
            None
        })
        .await;
        match result {
            Some(Some(Ok(value))) => Ok(value),
            Some(Some(Err(err))) => Err(err.into()),
            _ => Err(ClipboardDbusError::Disabled(
                "compositor request timed out".into(),
            )),
        }
    }
}

#[interface(name = "org.tuna.Shell.ClipboardHistory1")]
impl Service {
    #[zbus(property)]
    async fn version(&self) -> u32 {
        1
    }

    #[zbus(property)]
    async fn enabled(&self) -> bool {
        self.props.enabled.load(Ordering::Acquire)
    }

    #[zbus(property)]
    async fn max_items(&self) -> u32 {
        self.props.max_items.load(Ordering::Acquire)
    }

    #[zbus(property)]
    async fn max_age(&self) -> u32 {
        self.props.max_age.load(Ordering::Acquire)
    }

    #[zbus(property)]
    async fn max_item_size(&self) -> u32 {
        MAX_ENTRY_BYTES as u32
    }

    async fn list(
        &self,
        offset: u32,
        limit: u32,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Vec<WireClipItem>, ClipboardDbusError> {
        let items = self
            .dispatch(conn, &header, |reply| Method::List {
                offset,
                limit,
                reply,
            })
            .await?;
        Ok(items.into_iter().map(to_wire_item).collect())
    }

    async fn get(
        &self,
        id: u64,
        mime_type: String,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Vec<u8>, ClipboardDbusError> {
        self.dispatch(conn, &header, |reply| Method::Get {
            id,
            mime_type,
            reply,
        })
        .await
    }

    async fn select(
        &self,
        id: u64,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), ClipboardDbusError> {
        self.dispatch(conn, &header, |reply| Method::Select { id, reply })
            .await
    }

    async fn paste(
        &self,
        id: u64,
        shift_app_ids: Vec<String>,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), ClipboardDbusError> {
        self.dispatch(conn, &header, |reply| Method::Paste {
            id,
            shift_app_ids,
            reply,
        })
        .await
    }

    async fn delete(
        &self,
        id: u64,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), ClipboardDbusError> {
        self.dispatch(conn, &header, |reply| Method::Delete { id, reply })
            .await
    }

    async fn clear(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), ClipboardDbusError> {
        self.dispatch(conn, &header, |reply| Method::Clear { reply })
            .await
    }

    #[zbus(signal)]
    async fn changed(ctxt: &SignalEmitter<'_>, generation: u64) -> zbus::Result<()>;
}

/// Event-loop handle for publishing settings updates and `Changed` signals.
#[derive(Clone)]
pub(crate) struct Handle {
    props: SharedProps,
    conn: Arc<OnceLock<Connection>>,
    signals: crate::dbus_signals::SignalQueue,
}

impl Default for Handle {
    fn default() -> Self {
        Self {
            props: SharedProps::default(),
            conn: Arc::default(),
            signals: crate::dbus_signals::SignalQueue::new("tuna-clipboard-signals"),
        }
    }
}

impl Handle {
    fn emit<B>(&self, interface: &'static str, member: &'static str, body: B)
    where
        B: serde::Serialize + zbus::DynamicType + Send + Sync + 'static,
    {
        let Some(conn) = self.conn.get() else {
            return;
        };
        let conn = conn.clone();
        self.signals.emit(async move {
            conn.emit_signal(None::<()>, PATH, interface, member, &body)
                .await
        });
    }

    pub(crate) fn publish_settings(&self, settings: Settings) {
        let enabled = settings.enabled;
        let max_items = settings.max_items as u32;
        let max_age = settings
            .max_age
            .map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX));
        let mut changed: HashMap<&'static str, Variant<'static>> = HashMap::new();
        if self.props.enabled.swap(enabled, Ordering::AcqRel) != enabled {
            changed.insert("Enabled", Variant::from(enabled));
        }
        if self.props.max_items.swap(max_items, Ordering::AcqRel) != max_items {
            changed.insert("MaxItems", Variant::from(max_items));
        }
        if self.props.max_age.swap(max_age, Ordering::AcqRel) != max_age {
            changed.insert("MaxAge", Variant::from(max_age));
        }
        if !changed.is_empty() {
            self.emit(
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                (INTERFACE, changed, Vec::<String>::new()),
            );
        }
    }

    pub(crate) fn emit_changed(&self, generation: u64) {
        self.emit(INTERFACE, "Changed", (generation,));
    }
}

pub(crate) fn serve(
    builder: zbus::connection::Builder<'_>,
    handle: &Handle,
    to_loop: calloop::channel::Sender<Request>,
    lookup: CallerLookup,
) -> zbus::Result<bool> {
    let service = Service {
        props: handle.props.clone(),
        to_loop,
        rate_limiter: Mutex::new(RateLimiter::default()),
        lookup,
    };
    let conn = zbus::block_on(builder.serve_at(PATH, service).build())?;
    let flags = zbus::fdo::RequestNameFlags::DO_NOT_QUEUE;
    if zbus::block_on(conn.request_name_with_flags(NAME, flags))?
        != zbus::fdo::RequestNameReply::PrimaryOwner
    {
        return Ok(false);
    }
    let _ = handle.conn.set(conn);
    Ok(true)
}

/// Start `org.tuna.Shell.ClipboardHistory` on the session bus.
pub(crate) fn start() -> (Handle, calloop::channel::Channel<Request>) {
    let handle = Handle::default();
    let (to_loop, from_dbus) = calloop::channel::channel();
    let served = handle.clone();
    let _ = std::thread::Builder::new()
        .name("tuna-clipboard-dbus".into())
        .spawn(move || {
            match serve(
                zbus::connection::Builder::session(),
                &served,
                to_loop,
                CallerLookup::Real,
            ) {
                Ok(true) => {
                    eprintln!("tuna-compositor: serving {NAME}");
                    loop {
                        std::thread::park();
                    }
                }
                Ok(false) => {
                    eprintln!("tuna-compositor: {NAME} is taken; clipboard D-Bus off");
                }
                Err(e) => {
                    eprintln!("tuna-compositor: clipboard D-Bus: no session bus: {e}");
                }
            }
        });
    (handle, from_dbus)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard_history::ClipboardHistory;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;

    struct Bus(Child, String);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn private_bus() -> Bus {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("private test bus starts");
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Bus(child, address.trim().to_owned())
    }

    fn connect(bus: &Bus) -> Connection {
        zbus::block_on(
            zbus::connection::Builder::address(bus.1.as_str())
                .method_timeout(Duration::from_secs(5))
                .build(),
        )
        .unwrap()
    }

    fn assert_clip_error<T: std::fmt::Debug>(result: zbus::Result<T>, member: &str) {
        let expected = format!("org.tuna.Shell.ClipboardHistory.Error.{member}");
        match result {
            Err(zbus::Error::MethodError(name, _, _)) => assert_eq!(name.as_str(), expected),
            other => panic!("expected {expected}, got {other:?}"),
        }
    }

    #[test]
    fn rate_limiter_allows_20_calls_per_second_and_rejects_21st() {
        let mut limiter = RateLimiter::default();
        let t0 = Instant::now();
        for i in 0..RATE_LIMIT_PER_SEC {
            assert!(limiter.allow(":1.1", t0), "call {i} should succeed");
        }
        assert!(!limiter.allow(":1.1", t0), "21st call must be TooBusy");
        // Another client has its own bucket.
        assert!(limiter.allow(":1.2", t0));
        // After 1 second + 1 ms, calls succeed again.
        assert!(limiter.allow(":1.1", t0 + Duration::from_millis(1001)));
    }

    #[test]
    fn grant_logic_enforces_identity_prompts_once_and_supports_revocation() {
        let mut grants = ClipboardGrants::default();
        // No app id: refused with no prompt.
        assert_eq!(
            grants.authorize(None, false, true),
            Err(RpcError::NotAllowed)
        );
        assert_eq!(grants.take_consent_update(), None);

        // Unknown app id: NotAllowed + prompts once.
        assert_eq!(
            grants.authorize(Some("org.tunaos.compass"), false, true),
            Err(RpcError::NotAllowed)
        );
        let prompt = grants.take_consent_update().unwrap().unwrap();
        assert_eq!(prompt.1, "org.tunaos.compass");
        // Second call while pending does not emit another prompt.
        assert_eq!(
            grants.authorize(Some("org.tunaos.compass"), false, true),
            Err(RpcError::NotAllowed)
        );
        assert_eq!(grants.take_consent_update(), None);

        // Answering Allow grants access.
        grants.answer_consent(prompt.0, Some(true), false);
        assert_eq!(grants.take_consent_update(), Some(None));
        assert_eq!(
            grants.authorize(Some("org.tunaos.compass"), false, true),
            Ok(())
        );

        // Locked and disabled refuse even granted callers.
        assert_eq!(
            grants.authorize(Some("org.tunaos.compass"), true, true),
            Err(RpcError::Locked)
        );
        assert_eq!(
            grants.authorize(Some("org.tunaos.compass"), false, false),
            Err(RpcError::Disabled)
        );

        // Revoking via allowed-clients removes grant and prompts again.
        grants.set_clients(Vec::new(), Vec::new());
        assert_eq!(
            grants.authorize(Some("org.tunaos.compass"), false, true),
            Err(RpcError::NotAllowed)
        );
        let prompt2 = grants.take_consent_update().unwrap().unwrap();
        // Answering Deny stores in denied-clients; further calls never prompt.
        grants.answer_consent(prompt2.0, Some(false), false);
        assert_eq!(grants.take_consent_update(), Some(None));
        assert_eq!(
            grants.authorize(Some("org.tunaos.compass"), false, true),
            Err(RpcError::NotAllowed)
        );
        assert_eq!(grants.take_consent_update(), None);

        // Lock cancels pending prompt without denying.
        assert_eq!(
            grants.authorize(Some("org.example.Other"), false, true),
            Err(RpcError::NotAllowed)
        );
        assert!(grants.take_consent_update().unwrap().is_some());
        grants.set_locked(true);
        assert_eq!(grants.take_consent_update(), Some(None));
        assert_eq!(
            grants.authorize(Some("org.example.Other"), false, true),
            Err(RpcError::NotAllowed)
        );
        assert!(grants.take_consent_update().unwrap().is_some());
    }

    #[test]
    fn closing_the_prompt_unanswered_records_nothing() {
        let mut grants = ClipboardGrants::default();
        assert_eq!(
            grants.authorize(Some("org.tunaos.compass"), false, true),
            Err(RpcError::NotAllowed)
        );
        let prompt = grants.take_consent_update().unwrap().unwrap();
        grants.answer_consent(prompt.0, None, false);
        assert_eq!(grants.take_consent_update(), Some(None));
        // Neither granted nor denied: the next call asks again.
        assert_eq!(
            grants.authorize(Some("org.tunaos.compass"), false, true),
            Err(RpcError::NotAllowed)
        );
        let again = grants.take_consent_update().unwrap().unwrap();
        assert_eq!(again.1, "org.tunaos.compass");
        assert_ne!(again.0, prompt.0);
        // A stale answer for the old request changes nothing.
        grants.answer_consent(prompt.0, Some(true), false);
        assert_eq!(grants.take_consent_update(), None);
    }

    #[test]
    fn private_bus_refuses_real_unidentified_caller_with_not_allowed() {
        let bus = private_bus();
        let handle = Handle::default();
        let (to_loop, from_dbus) = calloop::channel::channel();
        let server_thread = std::thread::spawn({
            let address = bus.1.clone();
            let handle = handle.clone();
            move || {
                assert!(serve(
                    zbus::connection::Builder::address(address.as_str()),
                    &handle,
                    to_loop,
                    CallerLookup::Real,
                )
                .unwrap());
                loop {
                    std::thread::park();
                }
            }
        });
        let client = connect(&bus);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !zbus::block_on(async {
            zbus::fdo::DBusProxy::new(&client)
                .await
                .unwrap()
                .name_has_owner(NAME.try_into().unwrap())
                .await
        })
        .unwrap_or(false)
        {
            assert!(Instant::now() < deadline, "service never owned name");
            std::thread::sleep(Duration::from_millis(10));
        }

        let handler = std::thread::spawn(move || {
            let mut grants = ClipboardGrants::default();
            grants.set_clients(vec!["org.tunaos.compass".into()], Vec::new());
            while let Ok(req) = from_dbus.recv() {
                let res = grants.authorize(req.app_id.as_deref(), false, true);
                match req.method {
                    Method::List { reply, .. } => reply.send(res.map(|()| Vec::new())),
                    Method::Get { reply, .. } => reply.send(res.map(|()| Vec::new())),
                    Method::Select { reply, .. }
                    | Method::Paste { reply, .. }
                    | Method::Delete { reply, .. }
                    | Method::Clear { reply } => reply.send(res),
                }
            }
        });

        let res = zbus::block_on(client.call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "List",
            &(0u32, 10u32),
        ));
        assert_clip_error(res, "NotAllowed");
        drop(client);
        drop(server_thread);
        drop(handler);
    }

    #[test]
    fn private_bus_integration_covers_grants_methods_errors_and_signals() {
        use futures_lite::StreamExt as _;
        let bus = private_bus();
        let handle = Handle::default();
        let settings = Settings::from_wire(true, 25, 3600, 300);
        handle.publish_settings(settings);

        let allowed_client = connect(&bus);
        let unknown_client = connect(&bus);
        let denied_client = connect(&bus);
        let allowed_name = allowed_client.unique_name().unwrap().to_string();
        let unknown_name = unknown_client.unique_name().unwrap().to_string();
        let denied_name = denied_client.unique_name().unwrap().to_string();

        let lookup = CallerLookup::Mock(Arc::new(move |sender| {
            if sender == allowed_name {
                (Some("org.tunaos.compass".into()), Some(100))
            } else if sender == unknown_name {
                (Some("org.example.Unknown".into()), Some(101))
            } else if sender == denied_name {
                (Some("org.example.Denied".into()), Some(102))
            } else {
                (None, None)
            }
        }));

        let (to_loop, from_dbus) = calloop::channel::channel();
        let address = bus.1.clone();
        let server_handle = handle.clone();
        std::thread::spawn(move || {
            assert!(serve(
                zbus::connection::Builder::address(address.as_str()),
                &server_handle,
                to_loop,
                lookup,
            )
            .unwrap());
            loop {
                std::thread::park();
            }
        });

        let watcher = connect(&bus);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !zbus::block_on(async {
            zbus::fdo::DBusProxy::new(&watcher)
                .await
                .unwrap()
                .name_has_owner(NAME.try_into().unwrap())
                .await
        })
        .unwrap_or(false)
        {
            assert!(Instant::now() < deadline, "service never owned name");
            std::thread::sleep(Duration::from_millis(10));
        }

        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(INTERFACE)
            .build()
            .unwrap();
        let mut changed_stream = zbus::block_on(zbus::MessageStream::for_match_rule(
            rule,
            &watcher,
            std::num::NonZeroUsize::new(32),
        ))
        .unwrap();

        let state = Arc::new(Mutex::new((
            {
                let mut h = ClipboardHistory::default();
                h.set_settings(settings, Instant::now());
                let now = Instant::now();
                h.client_selection(1, Some(&["text/plain;charset=utf-8".into()]));
                h.copied(
                    1,
                    "text/plain;charset=utf-8",
                    &Arc::from(&b"alpha"[..]),
                    now,
                );
                h.client_selection(2, Some(&["text/plain;charset=utf-8".into()]));
                h.copied(
                    2,
                    "text/plain;charset=utf-8",
                    &Arc::from(&b"https://tunaos.org"[..]),
                    now,
                );
                h.client_selection(
                    3,
                    Some(&[
                        "text/plain;charset=utf-8".into(),
                        "x-kde-passwordManagerHint".into(),
                    ]),
                );
                h.copied(
                    3,
                    "text/plain;charset=utf-8",
                    &Arc::from(&b"hunter2"[..]),
                    now,
                );
                let _ = h.take_dbus_changed();
                h
            },
            {
                let mut g = ClipboardGrants::default();
                g.set_clients(
                    vec!["org.tunaos.compass".into()],
                    vec!["org.example.Denied".into()],
                );
                g
            },
            false,                            // locked
            Vec::<(u64, Vec<String>)>::new(), // paste calls
        )));

        let loop_state = state.clone();
        let loop_handle = handle.clone();
        std::thread::spawn(move || {
            while let Ok(req) = from_dbus.recv() {
                let mut guard = loop_state.lock().unwrap();
                let (ref mut history, ref mut grants, locked, ref mut pastes) = *guard;
                let enabled = history.settings().enabled;
                let auth = grants.authorize(req.app_id.as_deref(), locked, enabled);
                match req.method {
                    Method::List {
                        offset,
                        limit,
                        reply,
                    } => reply.send(auth.map(|()| history.dbus_list(offset, limit))),
                    Method::Get {
                        id,
                        mime_type,
                        reply,
                    } => reply.send(auth.and_then(|()| {
                        history
                            .dbus_get(id, &mime_type)
                            .map(|b| b.to_vec())
                            .ok_or(RpcError::NotFound)
                    })),
                    Method::Select { id, reply } => reply.send(auth.and_then(|()| {
                        if !history.contains_public(id) {
                            return Err(RpcError::NotFound);
                        }
                        history.activate(id, Instant::now());
                        Ok(())
                    })),
                    Method::Paste {
                        id,
                        shift_app_ids,
                        reply,
                    } => reply.send(auth.and_then(|()| {
                        if !history.contains_public(id) {
                            return Err(RpcError::NotFound);
                        }
                        history.activate(id, Instant::now());
                        pastes.push((id, shift_app_ids));
                        Ok(())
                    })),
                    Method::Delete { id, reply } => reply.send(auth.and_then(|()| {
                        if history.dbus_delete(id) {
                            Ok(())
                        } else {
                            Err(RpcError::NotFound)
                        }
                    })),
                    Method::Clear { reply } => reply.send(auth.map(|()| history.clear())),
                }
                if let Some(generation) = history.take_dbus_changed() {
                    loop_handle.emit_changed(generation);
                }
            }
        });

        // Properties are readable without a grant.
        let prop = |name: &str| -> OwnedVariant {
            zbus::block_on(unknown_client.call_method(
                Some(NAME),
                PATH,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(INTERFACE, name),
            ))
            .unwrap()
            .body()
            .deserialize()
            .unwrap()
        };
        assert_eq!(u32::try_from(&prop("Version")).unwrap(), 1);
        assert!(bool::try_from(&prop("Enabled")).unwrap());
        assert_eq!(u32::try_from(&prop("MaxItems")).unwrap(), 25);
        assert_eq!(u32::try_from(&prop("MaxAge")).unwrap(), 3600);
        assert_eq!(
            u32::try_from(&prop("MaxItemSize")).unwrap(),
            MAX_ENTRY_BYTES as u32
        );

        // Denied and unknown callers get NotAllowed; only unknown triggers prompt.
        assert_clip_error(
            zbus::block_on(denied_client.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "List",
                &(0u32, 10u32),
            )),
            "NotAllowed",
        );
        assert_eq!(state.lock().unwrap().1.take_consent_update(), None);

        assert_clip_error(
            zbus::block_on(unknown_client.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "List",
                &(0u32, 10u32),
            )),
            "NotAllowed",
        );
        assert_eq!(
            state
                .lock()
                .unwrap()
                .1
                .take_consent_update()
                .unwrap()
                .unwrap()
                .1,
            "org.example.Unknown"
        );

        // Allowed caller lists non-sensitive entries (URL + Text), newest first.
        let reply = zbus::block_on(allowed_client.call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "List",
            &(0u32, 10u32),
        ))
        .unwrap();
        let items: Vec<WireClipItem> = reply.body().deserialize().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].1, "url");
        assert_eq!(items[0].3, "https://tunaos.org");
        assert_eq!(items[1].1, "text");
        assert_eq!(items[1].3, "alpha");
        let alpha_id = items[1].0;

        // Get returns bytes for offered MIME types, NotFound for missing mime or sensitive id.
        let bytes: Vec<u8> = zbus::block_on(allowed_client.call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "Get",
            &(alpha_id, "text/plain;charset=utf-8"),
        ))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
        assert_eq!(bytes, b"alpha");
        assert_clip_error(
            zbus::block_on(allowed_client.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "Get",
                &(alpha_id, "image/png"),
            )),
            "NotFound",
        );

        // Paste activates and passes shift_app_ids, emitting Changed(gen).
        zbus::block_on(allowed_client.call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "Paste",
            &(alpha_id, vec!["com.mitchellh.ghostty"]),
        ))
        .unwrap();
        assert_eq!(
            state.lock().unwrap().3,
            vec![(alpha_id, vec!["com.mitchellh.ghostty".to_owned()])]
        );
        let sig = zbus::block_on(changed_stream.next()).unwrap().unwrap();
        let (gen_val,): (u64,) = sig.body().deserialize().unwrap();
        assert!(gen_val >= 1);

        // Delete and Clear work and emit Changed.
        zbus::block_on(allowed_client.call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "Delete",
            &(alpha_id,),
        ))
        .unwrap();
        assert_clip_error(
            zbus::block_on(allowed_client.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "Delete",
                &(alpha_id,),
            )),
            "NotFound",
        );
        zbus::block_on(allowed_client.call_method(Some(NAME), PATH, Some(INTERFACE), "Clear", &()))
            .unwrap();
        let empty: Vec<WireClipItem> = zbus::block_on(allowed_client.call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "List",
            &(0u32, 10u32),
        ))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
        assert!(empty.is_empty());

        // Locked returns Locked; Disabled returns Disabled.
        state.lock().unwrap().2 = true;
        assert_clip_error(
            zbus::block_on(allowed_client.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "List",
                &(0u32, 10u32),
            )),
            "Locked",
        );
        state.lock().unwrap().2 = false;
        let off = Settings::from_wire(false, 25, 3600, 300);
        state.lock().unwrap().0.set_settings(off, Instant::now());
        handle.publish_settings(off);
        assert_clip_error(
            zbus::block_on(allowed_client.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "List",
                &(0u32, 10u32),
            )),
            "Disabled",
        );

        // Over 20 calls/s returns TooBusy.
        let mut saw_busy = false;
        for _ in 0..25 {
            let res = zbus::block_on(allowed_client.call_method(
                Some(NAME),
                PATH,
                Some(INTERFACE),
                "List",
                &(0u32, 10u32),
            ));
            if let Err(zbus::Error::MethodError(name, _, _)) = &res {
                if name.as_str() == "org.tuna.Shell.ClipboardHistory.Error.TooBusy" {
                    saw_busy = true;
                    break;
                }
            }
        }
        assert!(saw_busy, "21st call within 1 s must fail with TooBusy");
    }
}
