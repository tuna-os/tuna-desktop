//! GeoClue-fed `night-light-last-coordinates`.
//!
//! gsd 51's colour plugin (`gsd-night-light.c`) asks GeoClue2 for the
//! user's position as the `gsd-color` client and stores it in
//! `org.gnome.settings-daemon.plugins.color night-light-last-coordinates`,
//! which automatic Night Light then reads. Nothing did that here, so
//! automatic mode ran on stale coordinates. This module is that feed:
//! a GeoClue client on the system bus, and a writer that owns its own
//! `gio::Settings` on its own thread (native settings never cross
//! threads). The compositor's existing reader sees the write through its
//! `changed` watch and re-resolves the schedule.
//!
//! GeoClue absent, or the location master switch off, means no fix and
//! no write: the stored value is left alone.
use crate::night_light::{COLOR_SCHEMA, KEY_LAST_COORDINATES};
use futures_lite::StreamExt;
use gio::prelude::*;
use std::sync::mpsc;

const GEOCLUE: &str = "org.freedesktop.GeoClue2";
const MANAGER_PATH: &str = "/org/freedesktop/GeoClue2/Manager";
/// GeoClue's whitelisted id for gsd's colour plugin.
const DESKTOP_ID: &str = "gsd-color";
/// `GCLUE_ACCURACY_LEVEL_CITY`: sunrise/sunset needs no more.
const ACCURACY_CITY: u32 = 4;
/// Only report moves of at least this many metres.
const DISTANCE_THRESHOLD_M: u32 = 50_000;
/// A stored position within this many degrees counts as unchanged, so
/// GeoClue jitter does not rewrite the key (and wake the reader).
const MIN_MOVE_DEG: f64 = 0.01;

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

/// Start the feed on background threads. Returns immediately; absent
/// GeoClue or schema simply leaves the stored coordinates in use.
pub(crate) fn start() {
    let (tx, rx) = mpsc::channel::<(f64, f64)>();
    let _ = std::thread::Builder::new()
        .name("tuna-night-light-coords".into())
        .spawn(move || {
            // The settings are opened at the first fix, not at start. The
            // first GSettings in the process creates the default backend,
            // and the keyfile backend watches its file from the creating
            // thread's main context. This thread never runs one: had it
            // won that race at start, no reader in the compositor would
            // ever see a key changed by another process (G-SCROLL-X11's
            // `focus-indicator`, run 48197066530). The settings workers
            // that run a context have created it long before a fix.
            let Ok(first) = rx.recv() else {
                return;
            };
            let Some(settings) = writer_settings() else {
                return;
            };
            store_fix(&settings, first);
            while let Ok(fix) = rx.recv() {
                store_fix(&settings, fix);
            }
        });
    let _ = std::thread::Builder::new()
        .name("tuna-night-light-geoclue".into())
        .spawn(move || {
            let _ = zbus::block_on(follow(tx));
        });
}

async fn follow(tx: mpsc::Sender<(f64, f64)>) -> zbus::Result<()> {
    let connection = zbus::Connection::system().await?;
    follow_on(&connection, tx).await
}

/// Follow the GeoClue service on `connection` until the bus goes away or
/// a fix finds the receiver dropped.
async fn follow_on(
    connection: &zbus::Connection,
    tx: mpsc::Sender<(f64, f64)>,
) -> zbus::Result<()> {
    let manager = zbus::Proxy::new(
        connection,
        GEOCLUE,
        MANAGER_PATH,
        "org.freedesktop.GeoClue2.Manager",
    )
    .await?;
    let client_path: zbus::OwnedObjectPath = manager.call("GetClient", &()).await?;
    let client = zbus::Proxy::new(
        connection,
        GEOCLUE,
        client_path,
        "org.freedesktop.GeoClue2.Client",
    )
    .await?;
    client.set_property("DesktopId", DESKTOP_ID).await?;
    client
        .set_property("RequestedAccuracyLevel", ACCURACY_CITY)
        .await?;
    client
        .set_property("DistanceThreshold", DISTANCE_THRESHOLD_M)
        .await?;
    let mut updates = client.receive_signal("LocationUpdated").await?;
    client.call::<_, _, ()>("Start", &()).await?;
    // A fix GeoClue already holds arrives as a property, not a signal.
    if let Ok(path) = client
        .get_property::<zbus::OwnedObjectPath>("Location")
        .await
    {
        if let Some(fix) = read_location(connection, path).await {
            let _ = tx.send(fix);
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
                break;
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
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    /// Bound on every wait in the private-bus test.
    const WAIT: Duration = Duration::from_secs(20);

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

    const CLIENT_PATH: &str = "/org/freedesktop/GeoClue2/Client/1";

    fn path(path: &str) -> zbus::OwnedObjectPath {
        zbus::OwnedObjectPath::try_from(path).expect("stub path valid")
    }

    fn location_path(id: usize) -> zbus::OwnedObjectPath {
        path(&format!("{CLIENT_PATH}/Location/{id}"))
    }

    struct StubManager;

    #[zbus::interface(name = "org.freedesktop.GeoClue2.Manager")]
    impl StubManager {
        fn get_client(&self) -> zbus::OwnedObjectPath {
            path(CLIENT_PATH)
        }
    }

    /// What the client had asked for when it called `Start`.
    type Request = (String, u32, u32);

    struct StubClient {
        request: Request,
        started: bool,
        starts: mpsc::Sender<Request>,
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
            if self.started {
                location_path(0)
            } else {
                path("/")
            }
        }

        fn start(&mut self) {
            self.started = true;
            let _ = self.starts.send(self.request.clone());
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

    #[test]
    fn night_light_geoclue_follows_a_private_bus_service() {
        let held = (52.37, 4.89);
        let moved = (48.85, 2.35);
        let invalid = (INVALID_LATITUDE, INVALID_LONGITUDE);
        let last = (40.42, -3.7);

        let bus = TestBus::spawn();
        let (starts, started) = mpsc::channel();
        let mut service = bus
            .peer()
            .serve_at(MANAGER_PATH, StubManager)
            .serve_at(
                CLIENT_PATH,
                StubClient {
                    request: Request::default(),
                    started: false,
                    starts,
                },
            )
            .name(GEOCLUE);
        for (id, fix) in [held, moved, invalid, last].into_iter().enumerate() {
            service = service.serve_at(location_path(id), StubLocation(fix.0, fix.1));
        }
        let service = zbus::block_on(service.build()).expect("stub owns the GeoClue name");
        let emitter = zbus::object_server::SignalEmitter::new(&service, CLIENT_PATH).unwrap();
        let update = |old: usize, new: usize| {
            zbus::block_on(StubClient::location_updated(
                &emitter,
                location_path(old),
                location_path(new),
            ))
            .expect("stub emits LocationUpdated");
        };

        let connection = zbus::block_on(bus.peer().build()).expect("follower connects");
        let (tx, fixes) = mpsc::channel();
        let (ended_tx, ended) = mpsc::channel();
        let follower = std::thread::spawn(move || {
            let _ = zbus::block_on(follow_on(&connection, tx));
            let _ = ended_tx.send(());
        });

        let (_dir, settings) = memory_settings();
        let expect_stored = |fix: (f64, f64)| {
            let received = fixes.recv_timeout(WAIT).expect("a fix arrives");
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

        assert_eq!(
            started.recv_timeout(WAIT).expect("the client is started"),
            ("gsd-color".to_owned(), 4, 50_000)
        );
        // Held in the Location property when Start returns; no signal.
        expect_stored(held);
        update(0, 1);
        expect_stored(moved);
        // The invalid location is skipped: the next fix is the valid one.
        update(1, 2);
        update(2, 3);
        expect_stored(last);

        // Losing the bus ends the follower.
        drop(bus);
        ended.recv_timeout(WAIT).expect("the follower ends");
        follower.join().expect("the follower does not panic");
    }
}
