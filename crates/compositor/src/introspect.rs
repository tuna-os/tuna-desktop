//! GNOME Shell's `org.gnome.Shell.Introspect` (#61): the window list
//! xdg-desktop-portal-gnome shows in its "Share a window" picker, and
//! the running-apps list it uses for app-scoped sharing and its Background
//! portal. Adapted from niri's `src/dbus/gnome_shell_introspect.rs`
//! (GPL-3.0-or-later, like Tuna Desktop), with GNOME Shell's interface
//! shape (`shell-introspect.c`): version 3, `WindowsChanged` on every
//! change, and the same caller policy, since window titles are private.
//! Only the desktop portal may ask, unless `TUNA_INTROSPECT_UNRESTRICTED=1`
//! (GNOME's "unsafe mode", for tests and development).
//!
//! GNOME Shell serves this object under `org.gnome.Shell` too, and the
//! portal's Background implementation asks there (#410). That name is the
//! GTK shell's, which relays the object (`shell-common/src/introspect_forward.rs`)
//! through `org.tuna.Introspect` here, naming the original caller; this
//! service admits that caller with the same rule, so one policy guards
//! both names.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use zbus::message::Header;
use zbus::{fdo, interface, Connection, OwnedVariant, Variant};

use crate::mutter::{WindowSnapshot, Windows};

use tuna_shell_control::introspect::{INTERFACE, NAME, PATH};
pub const UNRESTRICTED_ENV: &str = "TUNA_INTROSPECT_UNRESTRICTED";
/// How long a caller's app id lookup may take (the clipboard API's bound).
const IDENTITY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Clone)]
struct Service {
    authority: crate::capture_security::Authority,
    windows: Windows,
    screen_size: Arc<Mutex<(i32, i32)>>,
    unrestricted: bool,
    animations_enabled: Arc<AtomicBool>,
}

/// `org.tuna.Introspect`: the same lists for a caller the shell relays
/// from `org.gnome.Shell`.
struct Forwarded(Service);

/// GNOME's app id for a window: its desktop file id, or `window:N` for
/// a window no app claims.
pub fn app_id(window: &WindowSnapshot) -> String {
    window
        .application_id
        .clone()
        .unwrap_or_else(|| desktop_app_id(window.id, window.app_id.as_deref()))
}

/// Existing desktop-ID normalization, applied to the owning application
/// window. Unknown parents use their own stable window identity.
pub fn desktop_app_id(id: u64, app: Option<&str>) -> String {
    match app.filter(|id| !id.is_empty()) {
        Some(id) if id.ends_with(".desktop") => id.to_owned(),
        Some(id) => format!("{id}.desktop"),
        None => format!("window:{id}"),
    }
}

/// One window's `a{sv}`, keyed like GNOME Shell's.
pub fn window_properties(window: &WindowSnapshot) -> HashMap<String, OwnedVariant> {
    let mut props = HashMap::new();
    let mut put = |key: &str, value: Variant<'_>| {
        if let Ok(value) = OwnedVariant::try_from(value) {
            props.insert(key.to_owned(), value);
        }
    };
    if let Some(id) = &window.sandboxed_app_id {
        put("sandboxed-app-id", Variant::from(id.clone()));
    }
    put("title", Variant::from(window.title.clone()));
    put("app-id", Variant::from(app_id(window)));
    put("client-type", Variant::from(u32::from(window.x11)));
    put("is-hidden", Variant::from(window.hidden));
    put("has-focus", Variant::from(window.focused));
    put("width", Variant::from(window.width.max(0) as u32));
    put("height", Variant::from(window.height.max(0) as u32));
    if let Some(class) = window.app_id.as_ref().filter(|_| window.x11) {
        put("wm-class", Variant::from(class.clone()));
    }
    props
}

/// GetWindows enumeration has a different eligibility rule from the app
/// list: a standalone application's auxiliary windows do not become pickable.
fn pickable_windows(windows: &[WindowSnapshot]) -> HashMap<u64, HashMap<String, OwnedVariant>> {
    windows
        .iter()
        .filter(|w| w.introspect_eligible)
        .map(|w| (w.id, window_properties(w)))
        .collect()
}

/// Running apps keyed by app id, each with the seats it has focus on.
pub fn running_apps(windows: &[WindowSnapshot]) -> HashMap<String, HashMap<String, OwnedVariant>> {
    let standalone: HashSet<_> = windows
        .iter()
        .filter(|w| w.standalone)
        .map(app_id)
        .collect();
    let mut apps: HashMap<String, (bool, Option<String>)> = HashMap::new();
    for window in windows {
        let id = app_id(window);
        if standalone.contains(&id) {
            let app = apps.entry(id).or_default();
            app.0 |= window.focused;
            if app.1.is_none() {
                app.1 = window.sandboxed_app_id.clone();
            }
        }
    }
    apps.into_iter()
        .map(|(id, (focused, sandboxed_app_id))| {
            let mut props = HashMap::new();
            if let Some(id) = sandboxed_app_id {
                if let Ok(value) = OwnedVariant::try_from(Variant::from(id)) {
                    props.insert("sandboxed-app-id".to_owned(), value);
                }
            }
            if focused {
                let seats = vec!["seat0".to_owned()];
                if let Ok(value) = OwnedVariant::try_from(Variant::from(seats)) {
                    props.insert("active-on-seats".to_owned(), value);
                }
            }
            (id, props)
        })
        .collect()
}

impl Service {
    async fn check_caller(&self, conn: &Connection, header: &Header<'_>) -> fdo::Result<()> {
        self.authority.unlocked()?;
        if self.unrestricted {
            return Ok(());
        }
        self.authority.admit(conn, header).await.map(|_| ())
    }

    async fn check_forwarded(
        &self,
        conn: &Connection,
        header: &Header<'_>,
        caller: &str,
    ) -> fdo::Result<()> {
        self.authority.unlocked()?;
        if self.unrestricted {
            return Ok(());
        }
        self.authority
            .admit_forwarded(conn, header, caller)
            .await
            .map(|_| ())
    }

    /// The verified app id of `caller`, for a relay the shell makes on its
    /// behalf (#1687). Only the supervised shell may ask, and never while
    /// locked. Empty when the caller is another user's, has no Flatpak
    /// metadata or `app-*.scope`, or the lookup outlives
    /// [`IDENTITY_TIMEOUT`]: the shell then refuses the call.
    async fn forwarded_app_id(
        &self,
        conn: &Connection,
        header: &Header<'_>,
        caller: &str,
    ) -> fdo::Result<String> {
        use crate::capture_security::{denied, CaptureCaller};
        self.authority.unlocked()?;
        if !self.unrestricted {
            let (_, relay) = self.authority.authenticate_caller(conn, header).await?;
            if relay != CaptureCaller::Shell {
                return Err(denied("only the supervised shell forwards calls"));
            }
        }
        let caller = zbus::names::UniqueName::try_from(caller)
            .map_err(|_| denied("caller must be a unique bus name"))?;
        let credentials = fdo::DBusProxy::new(conn)
            .await?
            .get_connection_credentials(caller.into())
            .await?;
        if credentials.unix_user_id() != Some(rustix::process::geteuid().as_raw()) {
            return Ok(String::new());
        }
        // Reading the caller's /proc may block on a slow filesystem: the
        // bounded worker pool does it, and a late answer counts as none.
        let cell = crate::sandbox_identity::discover_app_id_async(Arc::new(credentials));
        let deadline = std::time::Instant::now() + IDENTITY_TIMEOUT;
        let id = loop {
            if let Some(id) = cell.get() {
                break id.clone();
            }
            if std::time::Instant::now() >= deadline {
                break None;
            }
            async_io::Timer::after(std::time::Duration::from_millis(1)).await;
        };
        self.authority.unlocked()?;
        Ok(id.unwrap_or_default())
    }

    fn snapshot(&self) -> Vec<WindowSnapshot> {
        self.windows.lock().map(|w| w.clone()).unwrap_or_default()
    }
}

#[interface(name = "org.gnome.Shell.Introspect")]
impl Service {
    async fn get_windows(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<HashMap<u64, HashMap<String, OwnedVariant>>> {
        self.check_caller(conn, &header).await?;
        Ok(pickable_windows(&self.snapshot()))
    }

    async fn get_running_applications(
        &self,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<HashMap<String, HashMap<String, OwnedVariant>>> {
        self.check_caller(conn, &header).await?;
        Ok(running_apps(&self.snapshot()))
    }

    #[zbus(signal)]
    async fn windows_changed(ctxt: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn running_applications_changed(
        ctxt: &zbus::object_server::SignalEmitter<'_>,
    ) -> zbus::Result<()>;

    #[zbus(property)]
    fn animations_enabled(&self) -> bool {
        self.animations_enabled.load(Ordering::Acquire)
    }

    /// Logical dimensions of the whole desktop, including non-primary outputs.
    #[zbus(property)]
    fn screen_size(&self) -> (i32, i32) {
        self.screen_size.lock().map(|s| *s).unwrap_or((0, 0))
    }

    /// Lowercase in GNOME's interface XML, unlike its other properties.
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        3
    }
}

/// The contract's names (`tuna_shell_control::introspect`); the shell's
/// relay passes the original caller first.
#[interface(name = "org.tuna.Introspect")]
impl Forwarded {
    async fn get_windows_for(
        &self,
        caller: String,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<HashMap<u64, HashMap<String, OwnedVariant>>> {
        self.0.check_forwarded(conn, &header, &caller).await?;
        Ok(pickable_windows(&self.0.snapshot()))
    }

    async fn get_running_applications_for(
        &self,
        caller: String,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<HashMap<String, HashMap<String, OwnedVariant>>> {
        self.0.check_forwarded(conn, &header, &caller).await?;
        Ok(running_apps(&self.0.snapshot()))
    }

    /// `caller`'s verified app id, for the shell's
    /// `org.tunaos.compass.Shell.Windows` grant check (#1687).
    async fn caller_app_id_for(
        &self,
        caller: String,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<String> {
        self.0.forwarded_app_id(conn, &header, &caller).await
    }
}

/// The event loop's side: publish the window list, signal changes.
/// Signals go through a [`SignalQueue`](crate::dbus_signals::SignalQueue)
/// so publishing never waits on the bus (#657).
#[derive(Clone)]
pub struct Handle {
    pub windows: Windows,
    animations_enabled: Arc<AtomicBool>,
    screen_size: Arc<Mutex<(i32, i32)>>,
    conn: Arc<OnceLock<zbus::Connection>>,
    signals: crate::dbus_signals::SignalQueue,
}

impl Default for Handle {
    fn default() -> Self {
        Self {
            windows: Windows::default(),
            screen_size: Arc::default(),
            animations_enabled: Arc::new(AtomicBool::new(true)),
            conn: Arc::default(),
            signals: crate::dbus_signals::SignalQueue::new("tuna-introspect-signals"),
        }
    }
}

impl Handle {
    /// Queue one signal on the served connection, if any.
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

    /// Publish the same effective motion preference used by the compositor.
    pub fn publish_animations_enabled(&self, enabled: bool) {
        if self.animations_enabled.swap(enabled, Ordering::AcqRel) == enabled {
            return;
        }
        let changed = HashMap::from([("AnimationsEnabled", Variant::from(enabled))]);
        self.emit(
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            (INTERFACE, changed, Vec::<String>::new()),
        );
    }

    /// Update GNOME clients only when the effective desktop dimensions change.
    pub fn publish_screen_size(&self, size: (i32, i32)) {
        let Ok(mut current) = self.screen_size.lock() else {
            return;
        };
        if *current == size {
            return;
        }
        *current = size;
        drop(current);
        let changed = HashMap::from([("ScreenSize", Variant::from(size))]);
        self.emit(
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            (INTERFACE, changed, Vec::<String>::new()),
        );
    }

    /// Replace the window list; signal clients when it changed.
    pub fn publish(&self, snapshot: Vec<WindowSnapshot>) {
        let Ok(mut current) = self.windows.lock() else {
            return;
        };
        if *current == snapshot {
            return;
        }
        let apps_changed = running_apps(&current) != running_apps(&snapshot);
        *current = snapshot;
        drop(current);
        self.emit(INTERFACE, "WindowsChanged", ());
        if apps_changed {
            self.emit(INTERFACE, "RunningApplicationsChanged", ());
        }
    }
}

/// Serve Introspect on the session bus from a thread; quietly off when
/// there is no bus or a real GNOME Shell owns the name.
pub fn start(screen_size: (i32, i32), authority: crate::capture_security::Authority) -> Handle {
    let handle = Handle::default();
    handle.publish_screen_size(screen_size);
    let served = handle.clone();
    let _ = std::thread::Builder::new()
        .name("tuna-introspect".into())
        .spawn(
            move || match serve(zbus::connection::Builder::session(), &served, authority) {
                Ok(true) => {
                    eprintln!("tuna-compositor: serving {NAME}");
                    loop {
                        std::thread::park();
                    }
                }
                Ok(false) => eprintln!("tuna-compositor: {NAME} is taken; introspection off"),
                Err(e) => eprintln!("tuna-compositor: introspect: no session bus: {e}"),
            },
        );
    handle
}

/// Connect through `builder` and serve `handle`'s lists: GNOME's
/// interface and the shell's forwarded one on one object, under [`NAME`].
/// `Ok(false)` when another owner (a real GNOME Shell) has the name; on
/// success `handle` keeps the connection and signals changes on it.
pub fn serve(
    builder: zbus::connection::Builder<'_>,
    handle: &Handle,
    authority: crate::capture_security::Authority,
) -> zbus::Result<bool> {
    let service = Service {
        authority,
        windows: handle.windows.clone(),
        screen_size: handle.screen_size.clone(),
        animations_enabled: handle.animations_enabled.clone(),
        unrestricted: std::env::var(UNRESTRICTED_ENV).is_ok_and(|v| v == "1"),
    };
    let conn = zbus::block_on(
        builder
            .serve_at(PATH, service.clone())
            .serve_at(PATH, Forwarded(service))
            .build(),
    )?;
    let flags = zbus::fdo::RequestNameFlags::DO_NOT_QUEUE;
    if zbus::block_on(conn.request_name_with_flags(NAME, flags))?
        != zbus::fdo::RequestNameReply::PrimaryOwner
    {
        return Ok(false);
    }
    let _ = handle.conn.set(conn);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64, app: Option<&str>, focused: bool) -> WindowSnapshot {
        WindowSnapshot {
            id,
            title: format!("w{id}"),
            app_id: app.map(str::to_owned),
            application_id: None,
            sandboxed_app_id: None,
            width: 640,
            height: 480,
            focused,
            hidden: false,
            x11: false,
            standalone: true,
            introspect_eligible: true,
        }
    }

    /// #657: the event loop publishes every window-list and display
    /// change; a bus that stops reading must not stall it. The blocking
    /// emission this replaced parked the loop once the socket filled.
    #[test]
    fn publishing_never_waits_on_a_wedged_bus() {
        let (conn, _peer) = crate::dbus_signals::wedged_link();
        let handle = Handle::default();
        handle.conn.set(conn).unwrap();
        let started = std::time::Instant::now();
        for n in 0..5000u64 {
            handle.publish(vec![window(n, Some("org.gnome.Editor"), n % 2 == 0)]);
            handle.publish_screen_size((640 + n as i32, 480));
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "publishing waited on the bus for {elapsed:?}"
        );
        assert_eq!(*handle.screen_size.lock().unwrap(), (640 + 4999, 480));
    }

    /// Queued publication still reaches a reading client in order: the
    /// window list, then each ScreenSize value, the last one last.
    #[test]
    fn queued_publication_arrives_in_order() {
        use futures_lite::StreamExt as _;
        let (server_end, client_end) = std::os::unix::net::UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            zbus::block_on(
                zbus::connection::Builder::unix_stream(server_end)
                    .server(zbus::Guid::generate())
                    .p2p()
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
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .path(PATH)
            .build()
            .unwrap();
        let mut received = zbus::block_on(zbus::MessageStream::for_match_rule(
            rule,
            &client,
            std::num::NonZeroUsize::new(64),
        ))
        .unwrap();
        let handle = Handle::default();
        handle.conn.set(server.join().unwrap()).unwrap();
        handle.publish(vec![window(1, Some("org.gnome.Editor"), true)]);
        for width in [800, 1024, 1920] {
            handle.publish_screen_size((width, 1080));
        }
        let mut next = || zbus::block_on(received.next()).unwrap().unwrap();
        let members: Vec<String> = (0..2)
            .map(|_| next().header().member().unwrap().to_string())
            .collect();
        assert_eq!(members, ["WindowsChanged", "RunningApplicationsChanged"]);
        for width in [800, 1024, 1920] {
            let message = next();
            let (iface, changed, _): (String, HashMap<String, zbus::OwnedVariant>, Vec<String>) =
                message.body().deserialize().unwrap();
            assert_eq!(iface, INTERFACE);
            let size: (i32, i32) = changed["ScreenSize"].clone().try_into().unwrap();
            assert_eq!(size, (width, 1080));
        }
    }

    #[test]
    fn picker_filter_preserves_app_focus_and_eligible_transient_dialogs() {
        let normal = window(1, Some("org.gnome.Editor"), false);
        let mut dialog = window(2, Some("org.gnome.Editor"), false);
        dialog.standalone = false;
        let mut notification = window(3, Some("org.gnome.Editor"), true);
        notification.standalone = false;
        notification.introspect_eligible = false;
        let windows = vec![normal, dialog, notification];
        let pickable = pickable_windows(&windows);
        assert_eq!(pickable.len(), 2);
        assert!(pickable.contains_key(&1));
        assert!(pickable.contains_key(&2));
        assert!(!pickable.contains_key(&3));
        let apps = running_apps(&windows);
        assert_eq!(
            Vec::<String>::try_from(apps["org.gnome.Editor.desktop"]["active-on-seats"].clone())
                .unwrap(),
            vec!["seat0"]
        );
    }

    #[test]
    fn foreign_dialog_focus_uses_parent_app_without_rewriting_raw_class() {
        let parent = window(1, Some("org.gnome.TextEditor"), false);
        let mut picker = window(2, Some("org.gnome.Nautilus"), true);
        picker.standalone = false;
        picker.application_id = Some("org.gnome.TextEditor.desktop".into());
        picker.x11 = true;
        let props = window_properties(&picker);
        assert_eq!(
            String::try_from(props["app-id"].clone()).unwrap(),
            "org.gnome.TextEditor.desktop"
        );
        assert_eq!(
            String::try_from(props["wm-class"].clone()).unwrap(),
            "org.gnome.Nautilus"
        );
        let apps = running_apps(&[parent, picker]);
        assert_eq!(apps.len(), 1);
        assert_eq!(
            Vec::<String>::try_from(
                apps["org.gnome.TextEditor.desktop"]["active-on-seats"].clone()
            )
            .unwrap(),
            vec!["seat0"]
        );
    }

    #[test]
    fn app_ids_are_desktop_ids() {
        assert_eq!(
            app_id(&window(1, Some("org.gnome.Nautilus"), false)),
            "org.gnome.Nautilus.desktop"
        );
        assert_eq!(
            app_id(&window(2, Some("firefox.desktop"), false)),
            "firefox.desktop"
        );
        assert_eq!(app_id(&window(3, None, false)), "window:3");
        assert_eq!(app_id(&window(4, Some(""), false)), "window:4");
    }

    #[test]
    fn window_properties_follow_gnome_shell() {
        let props = window_properties(&window(7, Some("org.gnome.Calculator"), true));
        let get = |k: &str| props.get(k).cloned().expect(k);
        assert_eq!(String::try_from(get("title")).unwrap(), "w7");
        assert_eq!(
            String::try_from(get("app-id")).unwrap(),
            "org.gnome.Calculator.desktop"
        );
        assert_eq!(u32::try_from(get("client-type")).unwrap(), 0);
        assert!(bool::try_from(get("has-focus")).unwrap());
        assert_eq!(u32::try_from(get("width")).unwrap(), 640);
        assert!(
            !props.contains_key("wm-class"),
            "Wayland windows have no WM class"
        );
    }

    #[test]
    fn running_apps_group_windows_and_track_focus() {
        let apps = running_apps(&[
            window(1, Some("a"), false),
            window(2, Some("a"), true),
            window(3, Some("b"), false),
        ]);
        assert_eq!(apps.len(), 2);
        let seats =
            |id: &str| Vec::<String>::try_from(apps[id]["active-on-seats"].clone()).unwrap();
        assert_eq!(seats("a.desktop"), vec!["seat0".to_owned()]);
        assert!(!apps["b.desktop"].contains_key("active-on-seats"));
    }
    #[test]
    fn transient_only_apps_are_excluded_but_dialog_focus_belongs_to_standalone_apps() {
        let mut dialog = window(2, Some("a"), true);
        dialog.standalone = false;
        let mut provider = window(3, Some("provider"), false);
        provider.standalone = false;
        let standalone = window(1, Some("a"), false);
        let apps = running_apps(&[standalone.clone(), dialog.clone(), provider]);
        assert_eq!(apps.len(), 1);
        assert_eq!(
            Vec::<String>::try_from(apps["a.desktop"]["active-on-seats"].clone()).unwrap(),
            vec!["seat0".to_owned()]
        );
        assert!(running_apps(&[dialog.clone()]).is_empty());
        dialog.standalone = true;
        assert_eq!(
            running_apps(&[dialog]).len(),
            1,
            "detached dialog becomes standalone"
        );
    }
    #[test]
    fn sandbox_fields_are_optional_and_independent_of_spoofed_app_ids() {
        let plain = window(1, Some("org.example.Spoofed"), false);
        assert!(!window_properties(&plain).contains_key("sandboxed-app-id"));
        assert!(
            !running_apps(std::slice::from_ref(&plain))["org.example.Spoofed.desktop"]
                .contains_key("sandboxed-app-id")
        );
        let mut actual = window(2, Some("org.example.Spoofed"), true);
        actual.sandboxed_app_id = Some("org.gnome.TextEditor".into());
        let props = window_properties(&actual);
        assert_eq!(
            String::try_from(props["sandboxed-app-id"].clone()).unwrap(),
            "org.gnome.TextEditor"
        );
        assert_eq!(
            String::try_from(props["app-id"].clone()).unwrap(),
            "org.example.Spoofed.desktop"
        );
        let apps = running_apps(&[plain, actual]);
        assert_eq!(
            String::try_from(apps["org.example.Spoofed.desktop"]["sandboxed-app-id"].clone())
                .unwrap(),
            "org.gnome.TextEditor"
        );
    }
    #[test]
    fn x11_sandbox_identity_is_published_apart_from_a_forged_wm_class() {
        let mut actual = window(1, Some("org.example.Forged"), false);
        actual.x11 = true;
        actual.sandboxed_app_id = Some("org.example.Sandboxed".into());
        let text = |value: &OwnedVariant| String::try_from(value.clone()).unwrap();
        let windows = pickable_windows(std::slice::from_ref(&actual));
        assert_eq!(
            text(&windows[&1]["sandboxed-app-id"]),
            "org.example.Sandboxed"
        );
        assert_eq!(text(&windows[&1]["wm-class"]), "org.example.Forged");
        assert_eq!(text(&windows[&1]["app-id"]), "org.example.Forged.desktop");
        let apps = running_apps(&[actual]);
        assert_eq!(
            apps.keys().collect::<Vec<_>>(),
            ["org.example.Forged.desktop"]
        );
        assert_eq!(
            text(&apps["org.example.Forged.desktop"]["sandboxed-app-id"]),
            "org.example.Sandboxed"
        );
    }
}
