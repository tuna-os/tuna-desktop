//! GeoClue-fed `night-light-last-coordinates`.
//!
//! gsd 51's colour plugin (`gsd-night-light.c`) asks GeoClue2 for the
//! user's position as the `gnome-color-panel` client and stores it in
//! `org.gnome.settings-daemon.plugins.color night-light-last-coordinates`,
//! which automatic Night Light then reads. Nothing did that here, so
//! automatic mode ran on stale coordinates. This module is that feed:
//! a GeoClue client on the system bus, and a writer that owns its own
//! `gio::Settings` on its own thread (native settings never cross
//! threads). The compositor's existing reader sees the write through its
//! `changed` watch and re-resolves the schedule.
//!
//! The feed runs while the location master switch
//! (`org.gnome.system.location` `enabled`) is on: turning it off stops
//! and deletes the client, turning it on starts a new one. A session GeoClue refuses,
//! or one that ends because the service went away, is retried after a
//! doubling delay. No fix means no write: the stored value is left alone.
use crate::night_light::{COLOR_SCHEMA, KEY_LAST_COORDINATES};
use futures_lite::{future, StreamExt};
use gio::{glib, prelude::*};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};
use std::time::Duration;
use zbus::fdo::{DBusProxy, NameOwnerChangedStream};
use zbus::proxy::MethodFlags;

const GEOCLUE: &str = "org.freedesktop.GeoClue2";
const MANAGER_PATH: &str = "/org/freedesktop/GeoClue2/Manager";
/// gsd 51's `DESKTOP_ID` (`gsd-night-light.c`). GeoClue's shipped
/// `geoclue.conf` allows it as a system component, so the feed needs no
/// agent grant and does not light the location indicator.
const DESKTOP_ID: &str = "gnome-color-panel";
/// `GCLUE_ACCURACY_LEVEL_CITY`: sunrise/sunset needs no more.
const ACCURACY_CITY: u32 = 4;
/// Only report moves of at least this many metres.
const DISTANCE_THRESHOLD_M: u32 = 50_000;
/// A stored position within this many degrees counts as unchanged, so
/// GeoClue jitter does not rewrite the key (and wake the reader).
const MIN_MOVE_DEG: f64 = 0.01;
/// The Location Services master switch.
const LOCATION_SCHEMA: &str = "org.gnome.system.location";
const KEY_LOCATION_ENABLED: &str = "enabled";

/// The wait before a failed or lost session is tried again: `first`,
/// doubling up to `cap`.
#[derive(Clone, Copy)]
struct Retry {
    first: Duration,
    cap: Duration,
}

const RETRY: Retry = Retry {
    first: Duration::from_secs(2),
    cap: Duration::from_secs(5 * 60),
};

impl Retry {
    fn after(self, delay: Duration) -> Duration {
        delay.saturating_mul(2).min(self.cap)
    }
}

/// The master switch as the follower sees it: a plain value set from the
/// settings thread. Off until the first read.
#[derive(Default)]
struct LocationSwitch(Mutex<SwitchState>);

#[derive(Default)]
struct SwitchState {
    enabled: bool,
    /// Counts flips, so a quick off and on is still seen as a change.
    flips: u64,
    waiter: Option<Waker>,
}

impl LocationSwitch {
    fn set(&self, enabled: bool) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.enabled != enabled {
            state.enabled = enabled;
            state.flips += 1;
            if let Some(waiter) = state.waiter.take() {
                waiter.wake();
            }
        }
    }

    fn read(&self) -> (bool, u64) {
        let state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        (state.enabled, state.flips)
    }

    /// Wait until the switch has flipped since `seen`. One waiter.
    async fn flipped(&self, seen: u64) {
        future::poll_fn(|context| {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if state.flips != seen {
                return Poll::Ready(());
            }
            state.waiter = Some(context.waker().clone());
            Poll::Pending
        })
        .await
    }
}

/// A fix usable as coordinates: finite, latitude in -90..=90, longitude
/// in -180..=180. GeoClue reports `-1`-style sentinels as out of range.
pub(crate) fn valid_fix(latitude: f64, longitude: f64) -> bool {
    latitude.is_finite()
        && longitude.is_finite()
        && (-90.0..=90.0).contains(&latitude)
        && (-180.0..=180.0).contains(&longitude)
}

/// Whether `new` should replace the `stored` pair. An invalid stored
/// pair (the `(91, 181)` sentinel) is always replaced.
pub(crate) fn should_store(stored: (f64, f64), new: (f64, f64)) -> bool {
    if !valid_fix(new.0, new.1) {
        return false;
    }
    if !valid_fix(stored.0, stored.1) {
        return true;
    }
    (stored.0 - new.0).abs() >= MIN_MOVE_DEG || (stored.1 - new.1).abs() >= MIN_MOVE_DEG
}

/// Write `fix` to `night-light-last-coordinates` when it is valid and
/// moved. Returns whether the key was written.
pub(crate) fn store_fix(settings: &gio::Settings, fix: (f64, f64)) -> bool {
    let Some(stored) = settings.value(KEY_LAST_COORDINATES).get::<(f64, f64)>() else {
        return false;
    };
    should_store(stored, fix)
        && settings
            .set_value(KEY_LAST_COORDINATES, &fix.to_variant())
            .is_ok()
}

fn writer_settings() -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(COLOR_SCHEMA, true)?;
    schema
        .has_key(KEY_LAST_COORDINATES)
        .then(|| gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None))
}

/// [`store_fix`] on the installed schema, on the settings backend's thread.
fn save_fix(fix: (f64, f64)) {
    crate::settings_backend::run(move || {
        if let Some(settings) = writer_settings() {
            store_fix(&settings, fix);
        }
    });
}

fn location_settings() -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(LOCATION_SCHEMA, true)?;
    (schema.has_key(KEY_LOCATION_ENABLED)
        && schema.key(KEY_LOCATION_ENABLED).value_type().as_str() == "b")
        .then(|| gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None))
}

/// Mirror the master switch into `switch`. Changes arrive on the main
/// context `settings` was created under.
fn watch_location(settings: &gio::Settings, switch: Arc<LocationSwitch>) {
    let changed = switch.clone();
    // Connected BEFORE the first read: GSettings emits `changed` only for
    // keys read since.
    settings.connect_changed(Some(KEY_LOCATION_ENABLED), move |settings, key| {
        changed.set(settings.boolean(key));
    });
    switch.set(settings.boolean(KEY_LOCATION_ENABLED));
}

/// Follow the master switch on this thread, for the life of the process:
/// these settings may be the first in it, and then the default backend
/// watches its file from this thread's context. Without the schema or key
/// the location counts as enabled.
fn run_location_watch(switch: Arc<LocationSwitch>) {
    let context = glib::MainContext::new();
    let watched = context.with_thread_default(|| {
        let Some(settings) = location_settings() else {
            return false;
        };
        watch_location(&settings, switch.clone());
        glib::MainLoop::new(Some(&context), false).run();
        true
    });
    if !matches!(watched, Ok(true)) {
        switch.set(true);
    }
}

/// Start the feed on background threads. Returns immediately; absent
/// GeoClue or schema simply leaves the stored coordinates in use.
pub(crate) fn start() {
    let (tx, rx) = mpsc::channel::<(f64, f64)>();
    let _ = std::thread::Builder::new()
        .name("tuna-night-light-coords".into())
        .spawn(move || {
            // Each save opens its settings on the settings backend's
            // thread: this one runs no main context, so it must not create
            // the default backend (`settings_backend`).
            while let Ok(fix) = rx.recv() {
                save_fix(fix);
            }
        });
    let switch = Arc::new(LocationSwitch::default());
    let watched = switch.clone();
    if std::thread::Builder::new()
        .name("tuna-night-light-location".into())
        .spawn(move || run_location_watch(watched))
        .is_err()
    {
        switch.set(true);
    }
    let _ = std::thread::Builder::new()
        .name("tuna-night-light-geoclue".into())
        .spawn(move || {
            let _ = zbus::block_on(follow(&switch, tx));
        });
}

async fn follow(switch: &LocationSwitch, tx: mpsc::Sender<(f64, f64)>) -> zbus::Result<()> {
    let connection = zbus::Connection::system().await?;
    follow_on(&connection, switch, RETRY, tx).await
}

/// Why the follower stopped waiting.
enum Event {
    /// The master switch flipped.
    Flipped,
    /// GeoClue refused the session, or the retry delay is over.
    Failed,
    /// GeoClue lost its bus name, and its clients with it.
    Lost,
    /// The bus is gone, or nobody reads the fixes any more.
    Over,
}

/// Follow the GeoClue service on `connection` while `switch` is on, until
/// the bus goes away or a fix finds the receiver dropped.
async fn follow_on(
    connection: &zbus::Connection,
    switch: &LocationSwitch,
    retry: Retry,
    tx: mpsc::Sender<(f64, f64)>,
) -> zbus::Result<()> {
    // Followed throughout, so its end reports a lost bus in every state.
    let mut owners = DBusProxy::new(connection)
        .await?
        .receive_name_owner_changed_with_args(&[(0, GEOCLUE)])
        .await?;
    let manager = zbus::Proxy::new(
        connection,
        GEOCLUE,
        MANAGER_PATH,
        "org.freedesktop.GeoClue2.Manager",
    )
    .await?;
    let mut delay = retry.first;
    loop {
        let (enabled, seen) = switch.read();
        // `or` polls its first future first: once the switch is off, no
        // further fix is read or sent.
        let flipped = async {
            switch.flipped(seen).await;
            Event::Flipped
        };
        if !enabled {
            if let Event::Over = future::or(flipped, bus_lost(&mut owners)).await {
                return Ok(());
            }
            continue;
        }
        // Not cut short by a flip: GeoClue would keep a client whose path
        // never got here to be deleted. Nothing is started yet, so a flip
        // can wait for the reply.
        let lost = async { Err(service_lost(&mut owners).await) };
        let created = async {
            create_client(connection, &manager)
                .await
                .map_err(|_| Event::Failed)
        };
        let (client, event) = match future::or(lost, created).await {
            Err(event) => (None, event),
            Ok(client) => {
                let session = async {
                    match run_session(connection, &client, &tx, || delay = retry.first).await {
                        Ok(()) => Event::Over,
                        Err(_) => Event::Failed,
                    }
                };
                let event =
                    future::or(flipped, future::or(service_lost(&mut owners), session)).await;
                (Some(client), event)
            }
        };
        match event {
            // The connection goes, and GeoClue drops its clients.
            Event::Over => return Ok(()),
            Event::Flipped => {
                delay = retry.first;
                if let Some(client) = client {
                    send(&client, "Stop", &()).await;
                    send(&manager, "DeleteClient", client.path()).await;
                }
                continue;
            }
            // Without this the refused client would stay in GeoClue, and
            // the next `GetClient` would return it again.
            Event::Failed => {
                if let Some(client) = client {
                    send(&manager, "DeleteClient", client.path()).await;
                }
            }
            Event::Lost => {}
        }
        let wait = delay;
        delay = retry.after(delay);
        let flipped = async {
            switch.flipped(seen).await;
            Event::Flipped
        };
        let elapsed = async {
            async_io::Timer::after(wait).await;
            Event::Failed
        };
        match future::or(flipped, future::or(bus_lost(&mut owners), elapsed)).await {
            Event::Over => return Ok(()),
            Event::Flipped => delay = retry.first,
            Event::Failed | Event::Lost => {}
        }
    }
}

/// Wait for GeoClue's bus name to lose an owner. A first owner appearing
/// is GeoClue being activated, by this client or another.
async fn service_lost(owners: &mut NameOwnerChangedStream) -> Event {
    while let Some(change) = owners.next().await {
        if change.args().is_ok_and(|args| args.old_owner().is_some()) {
            return Event::Lost;
        }
    }
    Event::Over
}

/// Wait for the bus connection to end, whatever GeoClue does meanwhile.
async fn bus_lost(owners: &mut NameOwnerChangedStream) -> Event {
    while owners.next().await.is_some() {}
    Event::Over
}

/// Call `method` without waiting for the reply, which a hung service
/// would never send, and without activating a service that has gone.
async fn send<B>(proxy: &zbus::Proxy<'_>, method: &str, body: &B)
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let flags = MethodFlags::NO_REPLY_EXPECTED | MethodFlags::NO_AUTO_START;
    let _ = proxy.call_with_flags::<_, _, ()>(method, flags, body).await;
}

/// This connection's GeoClue client, for the caller to delete.
async fn create_client(
    connection: &zbus::Connection,
    manager: &zbus::Proxy<'_>,
) -> zbus::Result<zbus::Proxy<'static>> {
    let path: zbus::OwnedObjectPath = manager.call("GetClient", &()).await?;
    zbus::Proxy::new(connection, GEOCLUE, path, "org.freedesktop.GeoClue2.Client").await
}

/// Set up and start `client`, call `started` once GeoClue accepts it, and
/// send its fixes. Returns when a fix finds the receiver dropped.
async fn run_session(
    connection: &zbus::Connection,
    client: &zbus::Proxy<'_>,
    tx: &mpsc::Sender<(f64, f64)>,
    started: impl FnOnce(),
) -> zbus::Result<()> {
    client.set_property("DesktopId", DESKTOP_ID).await?;
    client
        .set_property("RequestedAccuracyLevel", ACCURACY_CITY)
        .await?;
    client
        .set_property("DistanceThreshold", DISTANCE_THRESHOLD_M)
        .await?;
    let mut updates = client.receive_signal("LocationUpdated").await?;
    client.call::<_, _, ()>("Start", &()).await?;
    started();
    // A fix GeoClue already holds arrives as a property, not a signal.
    if let Ok(path) = client
        .get_property::<zbus::OwnedObjectPath>("Location")
        .await
    {
        if let Some(fix) = read_location(connection, path).await {
            if tx.send(fix).is_err() {
                return Ok(());
            }
        }
    }
    while let Some(signal) = updates.next().await {
        let Ok((_old, new)) = signal
            .body()
            .deserialize::<(zbus::OwnedObjectPath, zbus::OwnedObjectPath)>()
        else {
            continue;
        };
        if let Some(fix) = read_location(connection, new).await {
            if tx.send(fix).is_err() {
                return Ok(());
            }
        }
    }
    Ok(())
}

async fn read_location(
    connection: &zbus::Connection,
    path: zbus::OwnedObjectPath,
) -> Option<(f64, f64)> {
    if path.as_str() == "/" {
        return None;
    }
    let location = zbus::Proxy::new(
        connection,
        GEOCLUE,
        path,
        "org.freedesktop.GeoClue2.Location",
    )
    .await
    .ok()?;
    let latitude: f64 = location.get_property("Latitude").await.ok()?;
    let longitude: f64 = location.get_property("Longitude").await.ok()?;
    valid_fix(latitude, longitude).then_some((latitude, longitude))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::night_light::{
        NightLightSchedule, RawSettings, INVALID_LATITUDE, INVALID_LONGITUDE,
    };
    use crate::settings_backend::testing::{gsettings, in_keyfile_child, reload_mid_write};
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};

    /// Bound on every wait in the private-bus tests.
    const WAIT: Duration = Duration::from_secs(20);
    /// Retry delays short enough to wait out in a test.
    const QUICK: Retry = Retry {
        first: Duration::from_millis(10),
        cap: Duration::from_millis(50),
    };

    /// The coordinates key on a memory backend. The directory holds the
    /// compiled schema and lives as long as the settings.
    fn memory_settings() -> (tempfile::TempDir, gio::Settings) {
        let dir = tempfile::tempdir().unwrap();
        let xml = format!(
            "<schemalist><schema id='{COLOR_SCHEMA}' path='/tuna/night-light-geoclue-proof/'>\
             <key name='{KEY_LAST_COORDINATES}' type='(dd)'><default>(91.0,181.0)</default></key>\
             </schema></schemalist>"
        );
        std::fs::write(dir.path().join("proof.gschema.xml"), xml).unwrap();
        assert!(Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = source.lookup(COLOR_SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        (dir, settings)
    }

    fn stored(settings: &gio::Settings) -> (f64, f64) {
        settings.value(KEY_LAST_COORDINATES).get().unwrap()
    }

    /// The schedule automatic mode resolves from the stored coordinates.
    fn automatic_schedule(settings: &gio::Settings) -> NightLightSchedule {
        let (latitude_deg, longitude_deg) = stored(settings);
        RawSettings {
            automatic: true,
            latitude_deg,
            longitude_deg,
            ..RawSettings::schema_defaults()
        }
        .into_config()
        .schedule
    }

    #[test]
    fn a_saved_fix_survives_a_keyfile_reload_in_the_middle_of_it() {
        let name = "night_light_geoclue::tests::\
                    a_saved_fix_survives_a_keyfile_reload_in_the_middle_of_it";
        let schemas = format!(
            "<schemalist><schema id='{COLOR_SCHEMA}' path='/tuna/night-light-geoclue-proof/'>\
             <key name='{KEY_LAST_COORDINATES}' type='(dd)'><default>(91.0,181.0)</default></key>\
             </schema></schemalist>"
        );
        if !in_keyfile_child(name, &schemas) {
            return;
        }
        crate::settings_backend::start();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                reload_mid_write(gio::Settings::new(COLOR_SCHEMA), KEY_LAST_COORDINATES);
                save_fix((52.37, 4.89));
            })
            .unwrap();
        assert_eq!(
            gsettings(&["get", COLOR_SCHEMA, KEY_LAST_COORDINATES]),
            "(52.369999999999997, 4.8899999999999997)"
        );
    }

    #[test]
    fn fixes_outside_the_globe_or_non_finite_are_refused() {
        assert!(valid_fix(52.37, 4.89));
        assert!(valid_fix(-90.0, 180.0));
        assert!(!valid_fix(91.0, 181.0));
        assert!(!valid_fix(f64::NAN, 0.0));
        assert!(!valid_fix(0.0, f64::INFINITY));
    }

    #[test]
    fn the_sentinel_is_replaced_and_jitter_is_not() {
        let sentinel = (INVALID_LATITUDE, INVALID_LONGITUDE);
        assert!(should_store(sentinel, (52.37, 4.89)));
        assert!(!should_store(sentinel, (91.0, 181.0)));
        assert!(!should_store((52.37, 4.89), (52.371, 4.891)));
        assert!(should_store((52.37, 4.89), (48.85, 2.35)));
        assert!(!should_store((52.37, 4.89), (f64::NAN, 2.35)));
    }

    #[test]
    fn a_geoclue_fix_reaches_the_key_and_turns_on_the_sunset_schedule() {
        let (_dir, settings) = memory_settings();

        assert!(store_fix(&settings, (52.37, 4.89)));
        assert_eq!(stored(&settings), (52.37, 4.89));
        assert!(
            !store_fix(&settings, (52.371, 4.891)),
            "jitter is not a write"
        );
        assert!(
            !store_fix(&settings, (200.0, 4.0)),
            "invalid fix is refused"
        );

        assert!(matches!(
            automatic_schedule(&settings),
            NightLightSchedule::Automatic { .. }
        ));
    }

    /// A `dbus-daemon` of the test's own, reached only by its explicit
    /// address and killed on drop.
    struct TestBus {
        child: Child,
        address: String,
    }

    impl TestBus {
        fn spawn() -> Self {
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("private test bus starts");
            let stdout = child.stdout.take().expect("bus prints its address");
            let mut bus = Self {
                child,
                address: String::new(),
            };
            BufReader::new(stdout)
                .read_line(&mut bus.address)
                .expect("bus address line readable");
            bus.address.truncate(bus.address.trim_end().len());
            bus
        }

        fn peer(&self) -> zbus::connection::Builder<'_> {
            zbus::connection::Builder::address(self.address.as_str()).method_timeout(WAIT)
        }
    }

    impl Drop for TestBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn path(path: &str) -> zbus::OwnedObjectPath {
        zbus::OwnedObjectPath::try_from(path).expect("stub path valid")
    }

    fn location_path(id: usize) -> zbus::OwnedObjectPath {
        path(&format!("/org/freedesktop/GeoClue2/Location/{id}"))
    }

    /// The n-th client object the stub made, counted from 1.
    fn client_path(id: usize) -> zbus::OwnedObjectPath {
        path(&format!("/org/freedesktop/GeoClue2/Client/{id}"))
    }

    /// GeoClue's client bookkeeping: `GetClient` returns the caller's
    /// client, made on first use, until `DeleteClient` drops it.
    struct StubManager {
        live: Option<zbus::OwnedObjectPath>,
        made: usize,
        /// `GetClient` replies only while the test does not hold this.
        gate: Arc<Mutex<()>>,
        asks: mpsc::Sender<()>,
        deletes: mpsc::Sender<zbus::OwnedObjectPath>,
        starts: mpsc::Sender<Request>,
        stops: mpsc::Sender<()>,
        tally: Arc<Mutex<Tally>>,
    }

    #[zbus::interface(name = "org.freedesktop.GeoClue2.Manager")]
    impl StubManager {
        async fn get_client(
            &mut self,
            #[zbus(object_server)] server: &zbus::ObjectServer,
        ) -> zbus::fdo::Result<zbus::OwnedObjectPath> {
            let _ = self.asks.send(());
            drop(self.gate.lock());
            if let Some(live) = &self.live {
                return Ok(live.clone());
            }
            self.made += 1;
            let made = client_path(self.made);
            let client = StubClient {
                request: Request::default(),
                held: None,
                tally: self.tally.clone(),
                starts: self.starts.clone(),
                stops: self.stops.clone(),
            };
            server.at(&made, client).await?;
            self.live = Some(made.clone());
            Ok(made)
        }

        async fn delete_client(
            &mut self,
            client: zbus::OwnedObjectPath,
            #[zbus(object_server)] server: &zbus::ObjectServer,
        ) -> zbus::fdo::Result<()> {
            if self.live.as_ref() == Some(&client) {
                self.live = None;
                server.remove::<StubClient, _>(&client).await?;
            }
            let _ = self.deletes.send(client);
            Ok(())
        }
    }

    /// What the client had asked for when it called `Start`.
    type Request = (String, u32, u32);

    /// `Start` calls across all of the stub's clients.
    struct Tally {
        /// Calls still to be refused.
        refusals: usize,
        /// Accepted calls; each one holds the next location.
        accepted: usize,
    }

    struct StubClient {
        request: Request,
        /// The location held since `Start`.
        held: Option<usize>,
        tally: Arc<Mutex<Tally>>,
        starts: mpsc::Sender<Request>,
        stops: mpsc::Sender<()>,
    }

    #[zbus::interface(name = "org.freedesktop.GeoClue2.Client")]
    impl StubClient {
        #[zbus(property)]
        fn desktop_id(&self) -> String {
            self.request.0.clone()
        }

        #[zbus(property)]
        fn set_desktop_id(&mut self, id: String) {
            self.request.0 = id;
        }

        #[zbus(property)]
        fn requested_accuracy_level(&self) -> u32 {
            self.request.1
        }

        #[zbus(property)]
        fn set_requested_accuracy_level(&mut self, level: u32) {
            self.request.1 = level;
        }

        #[zbus(property)]
        fn distance_threshold(&self) -> u32 {
            self.request.2
        }

        #[zbus(property)]
        fn set_distance_threshold(&mut self, metres: u32) {
            self.request.2 = metres;
        }

        /// `/` until started, as GeoClue reports "no location yet".
        #[zbus(property)]
        fn location(&self) -> zbus::OwnedObjectPath {
            self.held.map_or_else(|| path("/"), location_path)
        }

        /// Every call is reported; a refused one fails as GeoClue does
        /// for a client its agent does not authorize.
        fn start(&mut self) -> zbus::fdo::Result<()> {
            let _ = self.starts.send(self.request.clone());
            let mut tally = self.tally.lock().unwrap();
            if tally.refusals > 0 {
                tally.refusals -= 1;
                return Err(zbus::fdo::Error::AccessDenied("refused".into()));
            }
            self.held = Some(tally.accepted);
            tally.accepted += 1;
            Ok(())
        }

        fn stop(&self) {
            let _ = self.stops.send(());
        }

        #[zbus(signal)]
        async fn location_updated(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            old: zbus::OwnedObjectPath,
            new: zbus::OwnedObjectPath,
        ) -> zbus::Result<()>;
    }

    struct StubLocation(f64, f64);

    #[zbus::interface(name = "org.freedesktop.GeoClue2.Location")]
    impl StubLocation {
        #[zbus(property)]
        fn latitude(&self) -> f64 {
            self.0
        }

        #[zbus(property)]
        fn longitude(&self) -> f64 {
            self.1
        }
    }

    /// A stub GeoClue and a follower of it on one private bus.
    struct Feed {
        bus: TestBus,
        service: zbus::Connection,
        switch: Arc<LocationSwitch>,
        gate: Arc<Mutex<()>>,
        asks: mpsc::Receiver<()>,
        deletes: mpsc::Receiver<zbus::OwnedObjectPath>,
        starts: mpsc::Receiver<Request>,
        stops: mpsc::Receiver<()>,
        fixes: mpsc::Receiver<(f64, f64)>,
        ended: mpsc::Receiver<()>,
        follower: std::thread::JoinHandle<()>,
    }

    impl Feed {
        /// `locations` are served by index; the n-th accepted `Start`
        /// holds the n-th.
        fn new(enabled: bool, refusals: usize, retry: Retry, locations: &[(f64, f64)]) -> Self {
            let bus = TestBus::spawn();
            let gate = Arc::new(Mutex::new(()));
            let (asks_tx, asks) = mpsc::channel();
            let (deletes_tx, deletes) = mpsc::channel();
            let (starts_tx, starts) = mpsc::channel();
            let (stops_tx, stops) = mpsc::channel();
            let mut service = bus
                .peer()
                .serve_at(
                    MANAGER_PATH,
                    StubManager {
                        live: None,
                        made: 0,
                        gate: gate.clone(),
                        asks: asks_tx,
                        deletes: deletes_tx,
                        starts: starts_tx,
                        stops: stops_tx,
                        tally: Arc::new(Mutex::new(Tally {
                            refusals,
                            accepted: 0,
                        })),
                    },
                )
                .name(GEOCLUE);
            for (id, fix) in locations.iter().enumerate() {
                service = service.serve_at(location_path(id), StubLocation(fix.0, fix.1));
            }
            let service = zbus::block_on(service.build()).expect("stub owns the GeoClue name");

            let switch = Arc::new(LocationSwitch::default());
            switch.set(enabled);
            let connection = zbus::block_on(bus.peer().build()).expect("follower connects");
            let (tx, fixes) = mpsc::channel();
            let (ended_tx, ended) = mpsc::channel();
            let followed = switch.clone();
            let follower = std::thread::spawn(move || {
                let _ = zbus::block_on(follow_on(&connection, &followed, retry, tx));
                let _ = ended_tx.send(());
            });
            Self {
                bus,
                service,
                switch,
                gate,
                asks,
                deletes,
                starts,
                stops,
                fixes,
                ended,
                follower,
            }
        }

        /// Announce a new location from the first client.
        fn update(&self, old: usize, new: usize) {
            let emitter =
                zbus::object_server::SignalEmitter::new(&self.service, client_path(1)).unwrap();
            zbus::block_on(StubClient::location_updated(
                &emitter,
                location_path(old),
                location_path(new),
            ))
            .expect("stub emits LocationUpdated");
        }

        fn started(&self) -> Request {
            self.starts
                .recv_timeout(WAIT)
                .expect("the client is started")
        }

        fn fix(&self) -> (f64, f64) {
            self.fixes.recv_timeout(WAIT).expect("a fix arrives")
        }

        /// The next client the follower deletes.
        fn deleted(&self) -> zbus::OwnedObjectPath {
            self.deletes
                .recv_timeout(WAIT)
                .expect("the client is deleted")
        }

        /// GeoClue exits, forgetting its clients, and comes back.
        fn restart_service(&self) {
            zbus::block_on(async {
                assert!(self.service.release_name(GEOCLUE).await.unwrap());
                let manager = self
                    .service
                    .object_server()
                    .interface::<_, StubManager>(MANAGER_PATH)
                    .await
                    .unwrap();
                manager.get_mut().await.live = None;
                self.service.request_name(GEOCLUE).await.unwrap();
            });
        }

        /// Losing the bus ends the follower.
        fn end(self) {
            drop(self.bus);
            self.ended.recv_timeout(WAIT).expect("the follower ends");
            self.follower.join().expect("the follower does not panic");
        }
    }

    const AMSTERDAM: (f64, f64) = (52.37, 4.89);
    const PARIS: (f64, f64) = (48.85, 2.35);
    const MADRID: (f64, f64) = (40.42, -3.7);

    #[test]
    fn night_light_geoclue_follows_a_private_bus_service() {
        let invalid = (INVALID_LATITUDE, INVALID_LONGITUDE);
        let feed = Feed::new(true, 0, QUICK, &[AMSTERDAM, PARIS, invalid, MADRID]);

        let (_dir, settings) = memory_settings();
        let expect_stored = |fix: (f64, f64)| {
            let received = feed.fix();
            assert_eq!(received, fix);
            assert!(store_fix(&settings, received));
            assert_eq!(stored(&settings), fix);
            assert_eq!(
                automatic_schedule(&settings),
                NightLightSchedule::Automatic {
                    latitude_deg: fix.0,
                    longitude_deg: fix.1,
                }
            );
        };

        assert_eq!(feed.started(), ("gnome-color-panel".to_owned(), 4, 50_000));
        // Held in the Location property when Start returns; no signal.
        expect_stored(AMSTERDAM);
        feed.update(0, 1);
        expect_stored(PARIS);
        // The invalid location is skipped: the next fix is the valid one.
        feed.update(1, 2);
        feed.update(2, 3);
        expect_stored(MADRID);
        feed.end();
    }

    #[test]
    fn night_light_geoclue_retries_a_refused_start() {
        let feed = Feed::new(true, 1, QUICK, &[AMSTERDAM]);
        feed.started();
        feed.started();
        assert_eq!(feed.fix(), AMSTERDAM);
        feed.end();
    }

    #[test]
    fn night_light_geoclue_deletes_a_refused_client() {
        let feed = Feed::new(true, 2, QUICK, &[AMSTERDAM]);
        assert_eq!(feed.deleted(), client_path(1));
        assert_eq!(feed.deleted(), client_path(2));
        assert_eq!(feed.fix(), AMSTERDAM);
        assert!(
            feed.deletes.try_recv().is_err(),
            "the accepted client is kept"
        );
        feed.end();
    }

    #[test]
    fn night_light_geoclue_deletes_a_client_switched_off_before_it_arrives() {
        let feed = Feed::new(false, 0, QUICK, &[AMSTERDAM]);
        let held = feed.gate.lock().unwrap();
        feed.switch.set(true);
        feed.asks.recv_timeout(WAIT).expect("a client is asked for");
        feed.switch.set(false);
        drop(held);
        assert_eq!(feed.deleted(), client_path(1));
        assert!(feed.starts.try_recv().is_err(), "it is never started");

        feed.switch.set(true);
        assert_eq!(feed.fix(), AMSTERDAM);
        feed.end();
    }

    #[test]
    fn night_light_geoclue_waits_for_location_services() {
        let feed = Feed::new(false, 0, QUICK, &[AMSTERDAM]);
        assert!(
            feed.starts
                .recv_timeout(Duration::from_millis(300))
                .is_err(),
            "no client while Location Services is off"
        );
        feed.switch.set(true);
        assert_eq!(feed.fix(), AMSTERDAM);
        feed.started();
        assert!(feed.starts.try_recv().is_err(), "started once");
        feed.end();
    }

    #[test]
    fn night_light_geoclue_stops_and_restarts_with_location_services() {
        let feed = Feed::new(true, 0, QUICK, &[AMSTERDAM, PARIS, MADRID]);
        feed.started();
        assert_eq!(feed.fix(), AMSTERDAM);

        feed.switch.set(false);
        feed.stops
            .recv_timeout(WAIT)
            .expect("the client is stopped");
        assert_eq!(feed.deleted(), client_path(1));
        feed.update(0, 2);

        feed.switch.set(true);
        feed.started();
        // The update sent while off would have arrived first.
        assert_eq!(feed.fix(), PARIS);
        feed.end();
    }

    #[test]
    fn night_light_geoclue_starts_a_new_client_when_the_service_returns() {
        let feed = Feed::new(true, 0, QUICK, &[AMSTERDAM, PARIS]);
        feed.started();
        assert_eq!(feed.fix(), AMSTERDAM);

        feed.restart_service();
        feed.started();
        assert_eq!(feed.fix(), PARIS);
        assert!(
            feed.deletes.try_recv().is_err(),
            "the lost client died with its service"
        );
        feed.end();
    }

    #[test]
    fn night_light_geoclue_switch_cancels_the_retry_delay() {
        let hour = Duration::from_secs(3600);
        let never = Retry {
            first: hour,
            cap: hour,
        };
        let feed = Feed::new(true, 1, never, &[AMSTERDAM]);
        feed.started();
        feed.switch.set(false);
        feed.switch.set(true);
        assert_eq!(feed.fix(), AMSTERDAM);
        feed.end();
    }

    #[test]
    fn night_light_geoclue_retry_delay_doubles_to_the_cap() {
        let mut delay = RETRY.first;
        let mut seconds = Vec::new();
        for _ in 0..10 {
            seconds.push(delay.as_secs());
            delay = RETRY.after(delay);
        }
        assert_eq!(seconds, [2, 4, 8, 16, 32, 64, 128, 256, 300, 300]);
    }

    #[test]
    fn night_light_geoclue_switch_mirrors_the_location_key() {
        let dir = tempfile::tempdir().unwrap();
        let xml = format!(
            "<schemalist><schema id='{LOCATION_SCHEMA}' path='/tuna/location-proof/'>\
             <key name='{KEY_LOCATION_ENABLED}' type='b'><default>false</default></key>\
             </schema></schemalist>"
        );
        std::fs::write(dir.path().join("proof.gschema.xml"), xml).unwrap();
        assert!(Command::new("glib-compile-schemas")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        let source = gio::SettingsSchemaSource::from_directory(dir.path(), None, false).unwrap();
        let schema = source.lookup(LOCATION_SCHEMA, false).unwrap();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let backend = gio::memory_settings_backend_new();
                let settings = gio::Settings::new_full(&schema, Some(&backend), None);
                let switch = Arc::new(LocationSwitch::default());
                watch_location(&settings, switch.clone());
                assert_eq!(switch.read(), (false, 0));
                for (enabled, flips) in [(true, 1), (false, 2)] {
                    settings.set_boolean(KEY_LOCATION_ENABLED, enabled).unwrap();
                    while context.iteration(false) {}
                    assert_eq!(switch.read(), (enabled, flips));
                }
            })
            .unwrap();
    }
}
