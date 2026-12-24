//! `org.freedesktop.a11y.PointerLocator`, Orca's mouse review, served to
//! the same owned reader as the KeyboardMonitor beside it.
use super::{Event, Inner, Monitor, PATH};
use std::collections::HashMap;
use std::sync::MutexGuard;
use zbus::object_server::ResponseDispatchNotifier;
use zbus::{fdo, interface, message::Header, Connection, OwnedVariant};

/// What the pointer is over.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Under {
    /// No client surface: compositor-drawn desktop or chrome.
    #[default]
    Desktop,
    /// A client surface and the surface-local point. `pid` is `None` when
    /// the client's process cannot be identified.
    Client { pid: Option<u32>, x: f64, y: f64 },
}

/// The last pointer state the frame thread published, and the query that
/// waits for the next motion.
#[derive(Default)]
pub(super) struct Locator {
    stage: (f64, f64),
    under: Under,
    /// Counts published changes of `stage`.
    motion: u64,
    pending: Option<Pending>,
}
impl Locator {
    /// Forget what is under the pointer, as the session locks.
    pub(super) fn forget_surface(&mut self) {
        self.under = Under::Desktop;
    }
    /// Drop the pending request.
    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }
}

/// The admission a query was made under, and the motion its reply saw.
struct Pending {
    owner: String,
    epoch: u64,
    lifetime: u64,
    motion: u64,
}

impl Monitor {
    fn state(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().expect("a11y monitor lock poisoned")
    }
    /// Whether a reader is admitted, so the pointer is worth publishing.
    pub fn wants_pointer(&self) -> bool {
        self.state().pid != 0
    }
    /// The frame thread's view of the pointer. Never blocks on D-Bus.
    pub fn publish_pointer(&self, stage: (f64, f64), under: Under) {
        let mut inner = self.state();
        let locator = &mut inner.locator;
        if locator.stage != stage {
            locator.stage = stage;
            locator.motion = locator.motion.wrapping_add(1);
        }
        locator.under = under;
        let motion = locator.motion;
        let Some(pending) = locator.pending.take_if(|pending| pending.motion != motion) else {
            return;
        };
        let event = Event {
            epoch: pending.epoch,
            owner: pending.owner.clone(),
            key: None,
            lifetime: pending.lifetime,
            custom_modifier: false,
            pointer_moved: true,
        };
        // A full queue keeps the request for the next frame.
        if self.events.try_send(event).is_err() {
            inner.locator.pending = Some(pending);
        }
    }
    /// Whether the admission `event` was queued under still stands.
    pub(super) fn pointer_event_current(&self, event: &Event) -> bool {
        let inner = self.state();
        inner.pid != 0
            && inner.epoch == event.epoch
            && inner.lifetime == event.lifetime
            && inner.recipient.as_deref() == Some(event.owner.as_str())
            && !inner.revoked.contains(&event.owner)
    }
    #[cfg(test)]
    fn pointer_query_pending(&self) -> bool {
        self.state().locator.pending.is_some()
    }
}

pub(super) struct PointerLocator(pub(super) Monitor);

/// `org.freedesktop.a11y.PointerLocator`'s errors.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.a11y")]
pub(super) enum LocatorError {
    #[zbus(error)]
    ZBus(zbus::Error),
    UnknownToplevel(String),
}

#[interface(name = "org.freedesktop.a11y.PointerLocator")]
impl PointerLocator {
    /// Mutter 51.0 `handle_query_pointer`: reply about the surface under
    /// the pointer, and signal the first motion after the reply.
    async fn query_pointer(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<ResponseDispatchNotifier<(HashMap<String, OwnedVariant>, f64, f64)>, LocatorError>
    {
        let monitor = self.0.clone();
        let (owner, epoch) = monitor
            .authorize(conn, &header)
            .await
            .map_err(zbus::Error::from)?;
        let (stage, under, pending) = {
            let mut inner = monitor.state();
            if inner.epoch != epoch || inner.pid == 0 || inner.revoked.contains(&owner) {
                return Err(
                    zbus::Error::from(fdo::Error::AccessDenied("reader revoked".into())).into(),
                );
            }
            // As a grab does, so that losing this owner revokes it.
            if inner
                .recipient
                .as_ref()
                .is_some_and(|current| current != &owner)
            {
                inner.invalidate();
            }
            inner.recipient = Some(owner.clone());
            let pending = Pending {
                owner,
                epoch: inner.epoch,
                lifetime: inner.lifetime,
                motion: inner.locator.motion,
            };
            (inner.locator.stage, inner.locator.under, pending)
        };
        let mut app_data = HashMap::new();
        let (x, y) = match under {
            Under::Desktop => stage,
            Under::Client {
                pid: Some(pid),
                x,
                y,
            } => {
                app_data.insert("pid".to_owned(), OwnedVariant::from(pid as i32));
                (x, y)
            }
            Under::Client { pid: None, .. } => {
                // Mutter records the caller before it looks, so motion is
                // still signalled after this error.
                monitor.arm_pointer(pending);
                return Err(LocatorError::UnknownToplevel(
                    "Cannot get client a11y information".into(),
                ));
            }
        };
        Ok(ResponseDispatchNotifier::followed_by(
            (app_data, x, y),
            conn,
            async move { monitor.arm_pointer(pending) },
        ))
    }
    #[zbus(signal)]
    async fn pointer_position_changed(
        emitter: &zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::Result<()>;
}

impl Monitor {
    fn arm_pointer(&self, pending: Pending) {
        let mut inner = self.state();
        // Revocation between the call and its reply cancels it.
        if inner.pid != 0
            && inner.epoch == pending.epoch
            && inner.lifetime == pending.lifetime
            && !inner.revoked.contains(&pending.owner)
        {
            inner.locator.pending = Some(pending);
        }
    }
}

pub(super) fn emit_moved(conn: &Connection, owner: &str) -> zbus::Result<()> {
    zbus::block_on(conn.emit_signal(
        Some(owner),
        PATH,
        "org.freedesktop.a11y.PointerLocator",
        "PointerPositionChanged",
        &(),
    ))
}

#[cfg(test)]
mod tests {
    use super::super::{Monitor, NAME, PATH};
    use super::*;
    use std::io::BufRead;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    const LOCATOR: &str = "org.freedesktop.a11y.PointerLocator";
    type Reply = (HashMap<String, OwnedVariant>, f64, f64);

    struct Bus(Child, String);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    impl Bus {
        fn start() -> Self {
            let mut daemon = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("private test bus starts");
            let mut address = String::new();
            std::io::BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            Self(daemon, address.trim().to_owned())
        }
        fn builder(&self) -> zbus::connection::Builder<'static> {
            zbus::connection::Builder::address(self.1.clone().as_str())
        }
        fn connect(&self) -> zbus::Connection {
            zbus::block_on(
                self.builder()
                    .method_timeout(Duration::from_secs(5))
                    .build(),
            )
            .unwrap()
        }
    }

    /// A served monitor whose admitted reader is this test process.
    struct Fixture {
        monitor: Monitor,
        bus: Bus,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.monitor.shutdown();
        }
    }
    impl Fixture {
        fn new() -> Self {
            let bus = Bus::start();
            let (named, appeared) = std::sync::mpsc::channel();
            let monitor = Monitor::start_on(bus.builder(), move || named.send(()).unwrap());
            appeared.recv_timeout(Duration::from_secs(10)).unwrap();
            monitor.inner.lock().unwrap().pid = std::process::id();
            Self { monitor, bus }
        }
        /// An AT connection; `owner` takes Orca's KeyboardMonitor name.
        fn at(&self, owner: bool) -> At {
            let conn = self.bus.connect();
            if owner {
                zbus::block_on(conn.request_name("org.gnome.Orca.KeyboardMonitor")).unwrap();
            }
            let signals = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = signals.clone();
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface(LOCATOR)
                .member("PointerPositionChanged")
                .build()
                .unwrap();
            let mut stream =
                zbus::block_on(zbus::MessageStream::for_match_rule(rule, &conn, None)).unwrap();
            std::thread::spawn(move || {
                use futures_lite::StreamExt;
                while let Some(Ok(_)) = zbus::block_on(stream.next()) {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
            At { conn, signals }
        }
        fn armed(&self) -> bool {
            self.monitor.pointer_query_pending()
        }
        fn wait_armed(&self) {
            let end = Instant::now() + Duration::from_secs(5);
            while !self.armed() {
                assert!(Instant::now() < end, "the query never armed the signal");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
    struct At {
        conn: zbus::Connection,
        signals: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }
    impl At {
        fn query(&self) -> Result<Reply, String> {
            zbus::block_on(self.conn.call_method(
                Some(NAME),
                PATH,
                Some(LOCATOR),
                "QueryPointer",
                &(),
            ))
            .map(|reply| reply.body().deserialize::<Reply>().unwrap())
            .map_err(|error| match error {
                zbus::Error::FDO(error) => zbus::DBusError::name(&*error).to_string(),
                zbus::Error::MethodError(name, ..) => name.to_string(),
                other => other.to_string(),
            })
        }
        /// Signals seen after they had time to arrive.
        fn signals(&self) -> usize {
            std::thread::sleep(Duration::from_millis(200));
            self.signals.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
    const DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

    fn client(pid: Option<u32>) -> Under {
        Under::Client {
            pid,
            x: 3.0,
            y: 4.0,
        }
    }

    #[test]
    fn only_the_owned_reader_may_query() {
        let f = Fixture::new();
        let reader = f.at(true);
        let other = f.at(false);
        assert_eq!(other.query().unwrap_err(), DENIED);
        // The name alone is not enough: the process must be our child.
        f.monitor.inner.lock().unwrap().pid = std::process::id() + 1;
        assert_eq!(reader.query().unwrap_err(), DENIED);
        f.monitor.publish_pointer((1.0, 1.0), Under::Desktop);
        assert_eq!(reader.signals() + other.signals(), 0);
    }

    #[test]
    fn replies_describe_the_surface_under_the_pointer() {
        let f = Fixture::new();
        let reader = f.at(true);
        f.monitor.publish_pointer((40.0, 50.0), client(Some(77)));
        let (data, x, y) = reader.query().unwrap();
        assert_eq!(data.len(), 1);
        assert_eq!(i32::try_from(&data["pid"]).unwrap(), 77);
        assert_eq!((x, y), (3.0, 4.0));
        f.monitor.publish_pointer((40.5, 50.0), Under::Desktop);
        let (data, x, y) = reader.query().unwrap();
        assert!(data.is_empty());
        assert_eq!((x, y), (40.5, 50.0));
        f.monitor.publish_pointer((41.0, 50.0), client(None));
        assert_eq!(
            reader.query().unwrap_err(),
            "org.freedesktop.a11y.UnknownToplevel"
        );
    }

    #[test]
    fn one_signal_per_query_on_the_first_motion() {
        let f = Fixture::new();
        let reader = f.at(true);
        let bystander = f.at(false);
        f.monitor.publish_pointer((1.0, 1.0), Under::Desktop);
        f.monitor.publish_pointer((2.0, 1.0), Under::Desktop);
        assert_eq!(reader.signals(), 0, "no signal without a query");
        reader.query().unwrap();
        f.wait_armed();
        f.monitor.publish_pointer((2.0, 1.0), client(Some(1)));
        assert_eq!(reader.signals(), 0, "the pointer has not moved");
        f.monitor.publish_pointer((3.0, 1.0), Under::Desktop);
        f.monitor.publish_pointer((4.0, 1.0), Under::Desktop);
        assert_eq!(reader.signals(), 1);
        reader.query().unwrap();
        f.wait_armed();
        f.monitor.publish_pointer((5.0, 1.0), Under::Desktop);
        assert_eq!(reader.signals(), 2);
        assert_eq!(bystander.signals(), 0, "signals are unicast");
    }

    #[test]
    fn owner_loss_and_revocation_cancel_the_pending_signal() {
        for revoke in [false, true] {
            let f = Fixture::new();
            let reader = f.at(true);
            f.monitor.publish_pointer((1.0, 1.0), Under::Desktop);
            reader.query().unwrap();
            f.wait_armed();
            if revoke {
                f.monitor.revoke_reader();
            } else {
                zbus::block_on(reader.conn.release_name("org.gnome.Orca.KeyboardMonitor")).unwrap();
                let end = Instant::now() + Duration::from_secs(5);
                while f.armed() {
                    assert!(Instant::now() < end, "owner loss kept the request");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            assert!(!f.armed());
            f.monitor.publish_pointer((2.0, 1.0), Under::Desktop);
            assert_eq!(reader.signals(), 0);
        }
    }

    #[test]
    fn locking_forgets_the_session_window_under_the_pointer() {
        let f = Fixture::new();
        let reader = f.at(true);
        f.monitor.publish_pointer((40.0, 50.0), client(Some(77)));
        // Nothing publishes between the lock and the query.
        f.monitor.set_locked(true);
        let (data, x, y) = reader.query().unwrap();
        assert!(data.is_empty());
        assert_eq!((x, y), (40.0, 50.0));
    }
}
