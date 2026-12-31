//! Portal lockdown: `org.gnome.desktop.privacy` on the portal bus.
//!
//! This is Tuna's half of the GNOME camera-denial chain. Upstream,
//! `xdg-desktop-portal-gnome` binds the privacy kill-switches to the
//! standard `org.freedesktop.impl.portal.Lockdown` properties and
//! `xdg-desktop-portal`'s Camera portal denies new sessions while
//! `disable-camera` reads true. Tuna cannot assume that backend is
//! installed, so the shell host publishes the same interface itself,
//! from the same keys, at the same path — a session whose portal
//! configuration maps `Lockdown` here gets identical denial without
//! GNOME's backend.
//!
//! The core ([`PrivacyPolicy`](crate::settings::PrivacyPolicy),
//! settings reads/writes) is wire-free. This D-Bus edge mirrors
//! [`NotificationBus`](crate::intake::NotificationBus): the panel's
//! slow tick calls [`LockdownBus::ensure`] plus
//! [`LockdownBus::poll`], and a taken name (or no bus) reads as no
//! publisher — never a hang. Property sets from the bus persist back
//! to GSettings on the next poll, so the interface stays read-write
//! like the standard XML without touching gio from zbus threads.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use zbus::object_server::{DispatchResult, Interface, SignalEmitter};

use crate::settings::{
    refresh_privacy, write_disable_camera, write_disable_microphone, write_disable_sound_output,
    PrivacyPolicy, SettingsBackend,
};

/// Tuna desktop backend name for the portal `Lockdown` interface.
/// Portal configuration maps the interface here; other portal
/// interfaces stay with the configured backend (GNOME/GTK).
pub const LOCKDOWN_NAME: &str = "org.freedesktop.impl.portal.desktop.tuna";
/// Standard backend object path (`DESKTOP_DBUS_PATH` in
/// `xdg-desktop-portal`).
pub const LOCKDOWN_PATH: &str = "/org/freedesktop/portal/desktop";
/// Standard lockdown interface (all three device properties).
pub const LOCKDOWN_IFACE: &str = "org.freedesktop.impl.portal.Lockdown";

/// The `Lockdown` object: wire calls become policy mutations. The
/// live policy is shared with [`LockdownBus`], which re-syncs it
/// from GSettings and emits `PropertiesChanged`; bus-originated
/// sets land in `pending` for the next poll to persist, so property
/// handlers on the zbus runtime never touch a settings backend. `staged`
/// tells the owner a set is waiting ([`LockdownBus::on_staged`]).
#[derive(Debug)]
struct Lockdown {
    live: Arc<Mutex<PrivacyPolicy>>,
    pending: Arc<Mutex<Option<PrivacyPolicy>>>,
    staged: Staged,
}

/// The owner's wake for a staged bus-originated set, installed once.
#[derive(Clone, Default)]
struct Staged(Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>);

impl Staged {
    fn notify(&self) {
        if let Some(wake) = self.0.get() {
            wake();
        }
    }
}

impl std::fmt::Debug for Staged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Staged")
            .field(&self.0.get().is_some())
            .finish()
    }
}

/// Standard access-dialog interface (`org.freedesktop.impl.portal.Access`).
pub const ACCESS_IFACE: &str = "org.freedesktop.impl.portal.Access";

/// The GTK backend, which draws the permission question of this shell.
const GTK_ACCESS_NAME: &str = "org.freedesktop.impl.portal.desktop.gtk";
const REQUEST_IFACE: &str = "org.freedesktop.impl.portal.Request";
/// Whose questions are passed on: the portal frontend's and the Accounts portal's.
const CALLERS: [&str; 2] = [
    "org.freedesktop.portal.Desktop",
    "org.tunaos.portal.Accounts",
];

/// How often a `Close` is passed on, 50 ms apart, while its call stays open.
const CLOSE_TRIES: u32 = 100;

/// A call that is open: who made it and at which handle.
type CallKey = (String, String);

#[derive(Debug, Default)]
struct Call {
    closed: bool,
    /// Its caller may ask and the GTK backend has the question: a `Close` goes there.
    asked: bool,
}

type Calls = Arc<Mutex<HashMap<CallKey, Call>>>;

fn open_calls(calls: &Calls) -> std::sync::MutexGuard<'_, HashMap<CallKey, Call>> {
    calls
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn sender(header: &zbus::message::Header<'_>) -> String {
    header.sender().map(ToString::to_string).unwrap_or_default()
}

fn no_answer(why: impl std::fmt::Display) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(format!("the question ended without an answer: {why}"))
}

/// Whether `sender` owns one of [`CALLERS`].
async fn may_ask(conn: &zbus::Connection, sender: &str) -> bool {
    let Ok(bus) = zbus::fdo::DBusProxy::new(conn).await else {
        return false;
    };
    for name in CALLERS {
        let Ok(name) = zbus::names::BusName::try_from(name) else {
            continue;
        };
        if bus
            .get_name_owner(name)
            .await
            .is_ok_and(|owner| owner.as_str() == sender)
        {
            return true;
        }
    }
    false
}

/// The arguments of `AccessDialog`: handle, app id, parent window, title, subtitle, body and
/// options.
type Question = (
    zbus::OwnedObjectPath,
    String,
    String,
    String,
    String,
    String,
    HashMap<String, zbus::OwnedVariant>,
);
type Answer = (u32, HashMap<String, zbus::OwnedVariant>);

/// Ask the GTK backend the question of an open call. zbus puts no time limit on the call: it
/// stays open as long as the dialog.
async fn pass_on(
    conn: &zbus::Connection,
    calls: &Calls,
    key: &CallKey,
    question: &Question,
) -> zbus::fdo::Result<Answer> {
    if !may_ask(conn, &key.0).await {
        return Err(zbus::fdo::Error::AccessDenied(
            "only the portals may ask".into(),
        ));
    }
    {
        let mut calls = open_calls(calls);
        // GTK sees every question as the shell's own: a second one at a handle would let its
        // caller close the first.
        if calls
            .iter()
            .any(|((_, handle), call)| *handle == key.1 && call.asked)
        {
            return Err(no_answer("this handle is open already"));
        }
        match calls.get_mut(key) {
            Some(call) if !call.closed => call.asked = true,
            _ => return Err(no_answer("closed")),
        }
    }
    let reply: Answer = conn
        .call_method(
            Some(GTK_ACCESS_NAME),
            LOCKDOWN_PATH,
            Some(ACCESS_IFACE),
            "AccessDialog",
            question,
        )
        .await
        .and_then(|reply| reply.body().deserialize())
        .map_err(no_answer)?;
    let closed = open_calls(calls).get(key).is_none_or(|call| call.closed);
    match reply {
        (0 | 1, _) if !closed => Ok(reply),
        (response, _) => Err(no_answer(format_args!("response {response}"))),
    }
}

/// The `Access` object, served beside [`Lockdown`] at the same path
/// (ADR 0034). The GTK shell has no dialog of its own: a question of
/// the portals is passed on to the GTK backend. Only its answers 0 and
/// 1 come back as answers. Everything else is a D-Bus error, so that no
/// refusal is saved that nobody made.
///
/// Written out by hand, not with `#[zbus::interface]`: a call has to be on record before zbus
/// reads the next message, else a `Close` sent right after it is lost.
#[derive(Debug, Default)]
struct Access {
    calls: Calls,
}

impl Access {
    /// Record the call, and leave the rest to a task of its own, which answers it.
    fn arrived(
        &self,
        conn: &zbus::Connection,
        msg: &zbus::Message,
    ) -> Result<(), zbus::BoxDBusError> {
        let question: Question = msg
            .body()
            .deserialize()
            .map_err(|e| zbus::fdo::Error::InvalidArgs(e.to_string()))?;
        let key = (sender(&msg.header()), question.0.to_string());
        match open_calls(&self.calls).entry(key.clone()) {
            std::collections::hash_map::Entry::Occupied(_) => {
                return Err(Box::new(no_answer("this handle is open already")));
            }
            std::collections::hash_map::Entry::Vacant(free) => {
                free.insert(Call::default());
            }
        }
        let record = key.clone();
        let (calls, task_conn, msg) = (self.calls.clone(), conn.clone(), msg.clone());
        // A thread for each open question, which lasts as long as its dialog.
        let spawned = std::thread::Builder::new()
            .name("access-dialog".into())
            .spawn(move || {
                zbus::block_on(async move {
                    let reply = pass_on(&task_conn, &calls, &key, &question).await;
                    open_calls(&calls).remove(&key);
                    let header = msg.header();
                    let sent = match reply {
                        Ok(answer) => task_conn.reply(&header, &answer).await,
                        Err(e) => task_conn.reply_dbus_error(&header, e).await.map(drop),
                    };
                    if let Err(e) = sent {
                        eprintln!("tuna-shell-host: AccessDialog reply failed: {e}");
                    }
                });
            });
        if let Err(e) = spawned {
            open_calls(&self.calls).remove(&record);
            return Err(Box::new(no_answer(e)));
        }
        Ok(())
    }
}

#[zbus::export::async_trait::async_trait]
impl Interface for Access {
    fn name() -> zbus::names::InterfaceName<'static> {
        zbus::names::InterfaceName::from_static_str_unchecked(ACCESS_IFACE)
    }

    /// The call future only records, so it runs in order with the other messages.
    fn spawn_tasks_for_methods(&self) -> bool {
        false
    }

    async fn get(
        &self,
        _property: &str,
        _server: &zbus::ObjectServer,
        _conn: &zbus::Connection,
        _header: Option<&zbus::message::Header<'_>>,
        _emitter: &SignalEmitter<'_>,
    ) -> Option<Result<zbus::OwnedVariant, zbus::BoxDBusError>> {
        None
    }

    async fn get_all(
        &self,
        _server: &zbus::ObjectServer,
        _conn: &zbus::Connection,
        _header: Option<&zbus::message::Header<'_>>,
        _emitter: &SignalEmitter<'_>,
    ) -> zbus::fdo::Result<HashMap<String, zbus::OwnedVariant>> {
        Ok(HashMap::new())
    }

    async fn set_mut(
        &mut self,
        _property: &str,
        _value: &zbus::Variant<'_>,
        _server: &zbus::ObjectServer,
        _conn: &zbus::Connection,
        _header: Option<&zbus::message::Header<'_>>,
        _emitter: &SignalEmitter<'_>,
    ) -> Option<Result<(), zbus::BoxDBusError>> {
        None
    }

    fn call<'call>(
        &'call self,
        _server: &'call zbus::ObjectServer,
        conn: &'call zbus::Connection,
        msg: &'call zbus::Message,
        name: zbus::names::MemberName<'call>,
    ) -> DispatchResult<'call> {
        if name.as_str() != "AccessDialog" {
            return DispatchResult::NotFound;
        }
        DispatchResult::Async(Box::pin(async move { self.arrived(conn, msg) }))
    }

    fn call_mut<'call>(
        &'call mut self,
        _server: &'call zbus::ObjectServer,
        _conn: &'call zbus::Connection,
        _msg: &'call zbus::Message,
        _name: zbus::names::MemberName<'call>,
    ) -> DispatchResult<'call> {
        DispatchResult::NotFound
    }

    fn introspect_to_writer(&self, writer: &mut dyn std::fmt::Write, level: usize) {
        let args = ["o", "s", "s", "s", "s", "s", "a{sv}"].map(|t| (t, "in"));
        let pad = " ".repeat(level);
        let _ = writeln!(writer, r#"{pad}<interface name="{ACCESS_IFACE}">"#);
        let _ = writeln!(writer, r#"{pad}  <method name="AccessDialog">"#);
        for (kind, direction) in args.into_iter().chain([("u", "out"), ("a{sv}", "out")]) {
            let _ = writeln!(
                writer,
                r#"{pad}    <arg type="{kind}" direction="{direction}"/>"#
            );
        }
        let _ = writeln!(writer, "{pad}  </method>\n{pad}</interface>");
    }
}

/// `org.freedesktop.impl.portal.Request`, at every path: an object made for each call would not
/// be there yet for a `Close` sent right after it.
struct Request {
    calls: Calls,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    /// Close the caller's own question, in the GTK backend too if it has it.
    async fn close(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> zbus::fdo::Result<()> {
        let handle = header.path().map(ToString::to_string).unwrap_or_default();
        let key = (sender(&header), handle);
        let refused =
            || zbus::fdo::Error::AccessDenied("only the caller may close its request".into());
        if !may_ask(conn, &key.0).await {
            return Err(refused());
        }
        {
            let mut calls = open_calls(&self.calls);
            let call = calls.get_mut(&key).ok_or_else(refused)?;
            call.closed = true;
            if !call.asked {
                return Ok(());
            }
        }
        // GTK has no such object until it has taken the question, so this asks again for as
        // long as the call is open: else its dialog would stay.
        for _ in 0..CLOSE_TRIES {
            let closed = conn
                .call_method(
                    Some(GTK_ACCESS_NAME),
                    key.1.as_str(),
                    Some(REQUEST_IFACE),
                    "Close",
                    &(),
                )
                .await;
            if closed.is_ok() || !open_calls(&self.calls).contains_key(&key) {
                break;
            }
            async_io::Timer::after(std::time::Duration::from_millis(50)).await;
        }
        Ok(())
    }
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Lockdown")]
impl Lockdown {
    /// Camera kill-switch. While true, the portal Camera interface
    /// denies new sessions (`NOT_ALLOWED`, "Camera access disabled").
    #[zbus(property, name = "disable-camera")]
    fn disable_camera(&self) -> bool {
        self.live
            .lock()
            .map(|policy| policy.camera_disabled)
            .unwrap_or(false)
    }

    /// Persist a bus-originated camera switch on the next poll.
    #[zbus(property, name = "disable-camera")]
    fn set_disable_camera(&mut self, disabled: bool) {
        self.stage(|policy| policy.camera_disabled = disabled);
    }

    /// Microphone kill-switch. No portal consumes it today; Tuna's
    /// PipeWire enforcer mutes sources while it reads true.
    #[zbus(property, name = "disable-microphone")]
    fn disable_microphone(&self) -> bool {
        self.live
            .lock()
            .map(|policy| policy.microphone_disabled)
            .unwrap_or(false)
    }

    /// Persist a bus-originated microphone switch on the next poll.
    #[zbus(property, name = "disable-microphone")]
    fn set_disable_microphone(&mut self, disabled: bool) {
        self.stage(|policy| policy.microphone_disabled = disabled);
    }

    /// Sound-output kill-switch. No portal consumes it today;
    /// Tuna's PipeWire enforcer mutes sinks while it reads true.
    #[zbus(property, name = "disable-sound-output")]
    fn disable_sound_output(&self) -> bool {
        self.live
            .lock()
            .map(|policy| policy.sound_output_disabled)
            .unwrap_or(false)
    }

    /// Persist a bus-originated sound-output switch on the next poll.
    #[zbus(property, name = "disable-sound-output")]
    fn set_disable_sound_output(&mut self, disabled: bool) {
        self.stage(|policy| policy.sound_output_disabled = disabled);
    }
}

impl Lockdown {
    /// Apply `change` to the live policy immediately (so a
    /// back-to-back read sees the set) and stage the result for
    /// GSettings persistence. A poisoned lock reads as no change.
    fn stage(&self, change: impl FnOnce(&mut PrivacyPolicy)) {
        {
            let Ok(mut live) = self.live.lock() else {
                return;
            };
            change(&mut live);
            let Ok(mut pending) = self.pending.lock() else {
                return;
            };
            *pending = Some(*live);
        }
        self.staged.notify();
    }
}

/// D-Bus edge behind the privacy policy: owns the Tuna backend name
/// when it is free. The served object and the panel share one
/// policy, so settings flips show up on the portal bus without a
/// copy, on the next poll.
pub struct LockdownBus {
    conn: Option<zbus::Connection>,
    live: Arc<Mutex<PrivacyPolicy>>,
    pending: Arc<Mutex<Option<PrivacyPolicy>>>,
    staged: Staged,
}

impl LockdownBus {
    /// Disconnected edge over a default (all-allowed) policy;
    /// [`LockdownBus::ensure`] connects.
    pub fn new() -> Self {
        Self {
            conn: None,
            live: Arc::new(Mutex::new(PrivacyPolicy::default())),
            pending: Arc::new(Mutex::new(None)),
            staged: Staged::default(),
        }
    }

    /// Run `wake` (from a zbus thread) after each bus-originated set is
    /// staged, so an owner that waits for events instead of polling
    /// knows to [`poll`](Self::poll). Installed once; a second call is
    /// ignored.
    pub fn on_staged(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.staged.0.set(Box::new(wake));
    }

    /// Whether a bus-originated set still waits to be persisted (the
    /// backend refused it on the last poll).
    pub fn has_pending(&self) -> bool {
        self.pending.lock().is_ok_and(|pending| pending.is_some())
    }

    /// Current live policy (what the bus object answers). A poisoned
    /// lock reads as all-allowed, like a fresh boot.
    pub fn policy(&self) -> PrivacyPolicy {
        self.live.lock().map(|policy| *policy).unwrap_or_default()
    }

    /// Connect the session bus, serve the lockdown object, and take
    /// the Tuna backend name without queueing. Returns true while we
    /// own the role. A taken name (or no bus) reads as no publisher:
    /// portal denial stays with whatever backend the portal
    /// configuration points at, and nothing else changes.
    pub fn ensure(&mut self) -> bool {
        self.connect(None)
    }

    /// [`LockdownBus::ensure`] over an explicit bus address, for a
    /// private daemon.
    pub fn ensure_at(&mut self, address: &str) -> bool {
        self.connect(Some(address))
    }

    /// Serve over an explicit bus address (`None` means the session
    /// bus). Tests point this at a private daemon; production passes
    /// `None` through [`LockdownBus::ensure`].
    fn connect(&mut self, address: Option<&str>) -> bool {
        if self.conn.is_some() {
            return true;
        }
        let builder = match address {
            Some(address) => zbus::connection::Builder::address(address),
            None => zbus::connection::Builder::session(),
        };
        let lockdown = Lockdown {
            live: self.live.clone(),
            pending: self.pending.clone(),
            staged: self.staged.clone(),
        };
        let access = Access::default();
        let request = Request {
            calls: access.calls.clone(),
        };
        let builder = builder
            .serve_at(LOCKDOWN_PATH, lockdown)
            .serve_at(LOCKDOWN_PATH, access);
        // Before the name is taken, so before anybody can ask.
        let built = zbus::block_on(async {
            let conn = builder.build().await?;
            conn.object_server().at_fallback("/", request).await?;
            Ok::<_, zbus::Error>(conn)
        });
        let conn = match built {
            Ok(conn) => conn,
            Err(e) => {
                eprintln!("tuna-shell-host: lockdown connect failed: {e}");
                return false;
            }
        };
        let reply = zbus::block_on(
            conn.request_name_with_flags(LOCKDOWN_NAME, zbus::fdo::RequestNameFlags::DO_NOT_QUEUE),
        );
        match reply {
            Ok(zbus::fdo::RequestNameReply::PrimaryOwner) => {
                self.conn = Some(conn);
                true
            }
            Ok(other) => {
                eprintln!("tuna-shell-host: lockdown name taken ({other:?}), publisher off");
                false
            }
            Err(e) => {
                eprintln!("tuna-shell-host: lockdown name request failed: {e}");
                false
            }
        }
    }

    /// One poll: persist bus-originated sets, re-sync the live policy
    /// from `backend`, and broadcast `PropertiesChanged` for whatever
    /// moved. Silent no-op without a connection; a refused write
    /// keeps the staged value for the next poll.
    pub fn poll(&mut self, backend: &dyn SettingsBackend) {
        self.flush_pending(backend);
        let before = self.policy();
        let mut synced = before;
        refresh_privacy(&mut synced, backend);
        if synced == before {
            return;
        }
        if let Ok(mut live) = self.live.lock() {
            *live = synced;
        }
        self.emit_changed(&before, &synced);
    }

    /// Persist a staged bus-originated policy to the backend. Each
    /// key writes independently; only a fully persisted stage
    /// clears, so a refused key is retried on the next poll.
    fn flush_pending(&mut self, backend: &dyn SettingsBackend) {
        let staged = self.pending.lock().map(|mut pending| pending.take());
        let Ok(Some(staged)) = staged else {
            return;
        };
        let ok = write_disable_camera(backend, staged.camera_disabled)
            & write_disable_microphone(backend, staged.microphone_disabled)
            & write_disable_sound_output(backend, staged.sound_output_disabled);
        if !ok {
            *self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(staged);
        }
    }

    /// Broadcast `PropertiesChanged` for the keys that moved between
    /// two policies. Emission never fails the mutation it reports: a
    /// dead bus logs and the live policy still stands.
    fn emit_changed(&self, before: &PrivacyPolicy, after: &PrivacyPolicy) {
        let Some(conn) = self.conn.as_ref() else {
            return;
        };
        let mut changed = HashMap::new();
        if before.camera_disabled != after.camera_disabled {
            changed.insert(
                "disable-camera".to_owned(),
                zbus::OwnedVariant::from(after.camera_disabled),
            );
        }
        if before.microphone_disabled != after.microphone_disabled {
            changed.insert(
                "disable-microphone".to_owned(),
                zbus::OwnedVariant::from(after.microphone_disabled),
            );
        }
        if before.sound_output_disabled != after.sound_output_disabled {
            changed.insert(
                "disable-sound-output".to_owned(),
                zbus::OwnedVariant::from(after.sound_output_disabled),
            );
        }
        if changed.is_empty() {
            return;
        }
        if let Err(e) = zbus::block_on(conn.emit_signal(
            None::<&str>,
            LOCKDOWN_PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(LOCKDOWN_IFACE, changed, Vec::<String>::new()),
        )) {
            eprintln!("tuna-shell-host: lockdown signal PropertiesChanged failed: {e}");
        }
    }
}

impl Default for LockdownBus {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MapBackend;

    #[test]
    fn poll_syncs_all_three_switches_and_keeps_absent() {
        let backend = MapBackend::with_values(&[
            (crate::settings::PRIVACY_SCHEMA, "disable-camera", "true"),
            (
                crate::settings::PRIVACY_SCHEMA,
                "disable-microphone",
                "true",
            ),
        ]);
        let mut bus = LockdownBus::new();
        assert_eq!(bus.policy(), PrivacyPolicy::default());
        bus.poll(&backend);
        assert_eq!(
            bus.policy(),
            PrivacyPolicy {
                camera_disabled: true,
                microphone_disabled: true,
                sound_output_disabled: false,
            }
        );
        // Absent keys keep their synced values, like a restart.
        bus.poll(&MapBackend::default());
        assert!(bus.policy().camera_disabled);
    }

    #[test]
    fn staged_bus_sets_persist_and_refused_keys_retry() {
        let backend = MapBackend::default();
        let mut bus = LockdownBus::new();
        *bus.pending.lock().expect("pending lock") = Some(PrivacyPolicy {
            camera_disabled: true,
            microphone_disabled: false,
            sound_output_disabled: true,
        });
        bus.poll(&backend);
        assert!(bus.pending.lock().expect("pending lock").is_none());
        assert_eq!(
            backend.boolean(crate::settings::PRIVACY_SCHEMA, "disable-camera"),
            Some(true)
        );
        assert_eq!(
            backend.boolean(crate::settings::PRIVACY_SCHEMA, "disable-sound-output"),
            Some(true)
        );

        // A refusing backend keeps the stage for the next poll.
        struct Refusing;
        impl SettingsBackend for Refusing {
            fn string(&self, _schema: &str, _key: &str) -> Option<String> {
                None
            }
            fn set_string(&self, _schema: &str, _key: &str, _value: &str) -> bool {
                false
            }
        }
        *bus.pending.lock().expect("pending lock") = Some(PrivacyPolicy {
            camera_disabled: false,
            microphone_disabled: true,
            sound_output_disabled: false,
        });
        bus.poll(&Refusing);
        assert!(bus.pending.lock().expect("pending lock").is_some());
    }

    /// Live stubs over a private session bus: a stub portal speaks
    /// the standard `Properties` shape to the real [`LockdownBus`]
    /// edge and listens for `PropertiesChanged`. Each test owns its
    /// daemon and address, so no session-bus name is touched and
    /// parallel tests never share a bus. Skips (loudly) when no bus
    /// daemon is available.
    mod live_bus {
        use std::time::Duration;

        use futures_lite::StreamExt;

        use super::super::{
            LockdownBus, ACCESS_IFACE, LOCKDOWN_IFACE, LOCKDOWN_NAME, LOCKDOWN_PATH,
        };
        use crate::settings::{MapBackend, PrivacyPolicy, SettingsBackend, PRIVACY_SCHEMA};

        /// Private bus daemon plus its address, or `None` when no
        /// daemon is usable (the caller skips the test).
        fn private_bus(home: Option<&std::path::Path>) -> Option<(String, std::process::Child)> {
            let mut command = std::process::Command::new("dbus-daemon");
            if let Some(home) = home {
                use std::os::unix::fs::PermissionsExt;
                let run = home.join("run");
                std::fs::create_dir_all(&run).expect("private bus runtime dir");
                std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700))
                    .expect("private bus runtime dir mode");
                // Activated services inherit the daemon's environment, not the
                // later portal child's. Keep permission-store writes private too.
                command
                    .env("HOME", home)
                    .env("XDG_DATA_HOME", home)
                    .env("XDG_CONFIG_HOME", home.join("config"))
                    .env("XDG_CACHE_HOME", home.join("cache"))
                    .env("XDG_STATE_HOME", home.join("state"))
                    .env("XDG_RUNTIME_DIR", home.join("run"));
            }
            let mut child = command
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()?;
            let stdout = child.stdout.take()?;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut reader = std::io::BufReader::new(stdout);
                use std::io::BufRead;
                let mut line = String::new();
                let line = reader.read_line(&mut line).ok().map(|_| line);
                let _ = tx.send(line);
            });
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(Some(line)) if !line.trim().is_empty() => Some((line.trim().to_owned(), child)),
                _ => {
                    let _ = child.kill();
                    None
                }
            }
        }

        /// Connect a client to the private bus, retrying while the
        /// daemon starts listening.
        fn client_conn(address: &str) -> Option<zbus::Connection> {
            for _ in 0..50 {
                match zbus::block_on(zbus::connection::Builder::address(address).build()) {
                    Ok(conn) => return Some(conn),
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
            None
        }

        /// Take the Tuna backend role on the private bus, retrying
        /// while the daemon starts listening.
        fn owned_bus(address: &str) -> Option<LockdownBus> {
            let mut bus = LockdownBus::new();
            for _ in 0..50 {
                if bus.connect(Some(address)) {
                    return Some(bus);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            None
        }

        fn properties_proxy(client: &zbus::Connection) -> Option<zbus::Proxy<'_>> {
            zbus::block_on(zbus::Proxy::new(
                client,
                LOCKDOWN_NAME,
                LOCKDOWN_PATH,
                "org.freedesktop.DBus.Properties",
            ))
            .ok()
        }

        fn get_bool(proxy: &zbus::Proxy<'_>, property: &str) -> bool {
            zbus::block_on(
                proxy.call::<&str, _, zbus::OwnedVariant>("Get", &(LOCKDOWN_IFACE, property)),
            )
            .expect("stub Get reaches lockdown")
            .try_into()
            .expect("lockdown property is a boolean")
        }

        /// Subscribe to `PropertiesChanged` before triggering it, so
        /// the emission cannot race the subscription.
        fn subscribe_changed(client: &zbus::Connection) -> zbus::MessageStream {
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface("org.freedesktop.DBus.Properties")
                .member("PropertiesChanged")
                .build()
                .expect("signal rule");
            zbus::block_on(zbus::MessageStream::for_match_rule(
                rule,
                client,
                std::num::NonZeroUsize::new(8),
            ))
            .expect("signal subscription")
        }

        #[test]
        fn stub_portal_sees_hyphenated_properties_and_change_signals() {
            let Some((address, mut daemon)) = private_bus(None) else {
                eprintln!("SKIP live lockdown test: no usable dbus-daemon on PATH");
                return;
            };
            let Some(mut bus) = owned_bus(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live lockdown test: private bus refused connections");
                return;
            };
            let Some(client) = client_conn(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live lockdown test: private bus refused connections");
                return;
            };
            let Some(proxy) = properties_proxy(&client) else {
                let _ = daemon.kill();
                panic!("lockdown proxy builds on a private bus");
            };

            // The wire names are the hyphenated standard ones — a
            // PascalCase publish would fail these Gets.
            assert!(!get_bool(&proxy, "disable-camera"));
            assert!(!get_bool(&proxy, "disable-microphone"));
            assert!(!get_bool(&proxy, "disable-sound-output"));

            let introspect: String = zbus::block_on(async {
                zbus::Proxy::new(
                    &client,
                    LOCKDOWN_NAME,
                    LOCKDOWN_PATH,
                    "org.freedesktop.DBus.Introspectable",
                )
                .await
                .expect("introspect proxy")
                .call::<&str, _, String>("Introspect", &())
                .await
            })
            .expect("stub Introspect reaches lockdown");
            for property in [
                "disable-camera",
                "disable-microphone",
                "disable-sound-output",
            ] {
                assert!(
                    introspect.contains(&format!("name=\"{property}\"")),
                    "introspection publishes {property}"
                );
            }
            assert!(
                introspect.contains(&format!("name=\"{ACCESS_IFACE}\"")),
                "introspection publishes the Access interface"
            );
            assert!(
                introspect.contains("name=\"AccessDialog\""),
                "introspection publishes AccessDialog"
            );

            // Settings flip -> poll -> portal-visible change signal.
            let mut changed = subscribe_changed(&client);
            let backend = MapBackend::with_values(&[
                (PRIVACY_SCHEMA, "disable-camera", "true"),
                (PRIVACY_SCHEMA, "disable-sound-output", "true"),
            ]);
            bus.poll(&backend);
            assert_eq!(
                bus.policy(),
                PrivacyPolicy {
                    camera_disabled: true,
                    microphone_disabled: false,
                    sound_output_disabled: true,
                }
            );
            assert!(get_bool(&proxy, "disable-camera"));
            assert!(!get_bool(&proxy, "disable-microphone"));
            let msg = zbus::block_on(changed.next())
                .expect("change signal arrives")
                .expect("change signal decodes");
            let (iface, values, _invalid): (
                String,
                std::collections::HashMap<String, zbus::OwnedVariant>,
                Vec<String>,
            ) = msg.body().deserialize().expect("change signal body");
            assert_eq!(iface, LOCKDOWN_IFACE);
            assert!(
                bool::try_from(values["disable-camera"].clone()).expect("bool value"),
                "change signal carries the camera flip"
            );
            assert!(
                bool::try_from(values["disable-sound-output"].clone()).expect("bool value"),
                "change signal carries the sound-output flip"
            );
            assert!(
                !values.contains_key("disable-microphone"),
                "unchanged keys stay out of the signal"
            );

            // A steady poll emits nothing further.
            bus.poll(&backend);
            assert!(bus.policy().camera_disabled);

            let _ = daemon.kill();
            let _ = bus;
        }

        #[test]
        fn bus_originated_set_persists_to_settings_on_poll() {
            let Some((address, mut daemon)) = private_bus(None) else {
                eprintln!("SKIP live lockdown test: no usable dbus-daemon on PATH");
                return;
            };
            let Some(mut bus) = owned_bus(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live lockdown test: private bus refused connections");
                return;
            };
            let Some(client) = client_conn(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live lockdown test: private bus refused connections");
                return;
            };
            let Some(proxy) = properties_proxy(&client) else {
                let _ = daemon.kill();
                panic!("lockdown proxy builds on a private bus");
            };

            zbus::block_on(proxy.call::<&str, _, ()>(
                "Set",
                &(
                    LOCKDOWN_IFACE,
                    "disable-microphone",
                    zbus::Variant::Bool(true),
                ),
            ))
            .expect("stub Set reaches lockdown");
            // The set answers immediately, before any poll.
            assert!(get_bool(&proxy, "disable-microphone"));

            let backend = MapBackend::default();
            bus.poll(&backend);
            assert_eq!(
                backend.boolean(PRIVACY_SCHEMA, "disable-microphone"),
                Some(true),
                "bus Set persists to the settings backend"
            );
            assert!(bus.policy().microphone_disabled);

            let _ = daemon.kill();
            let _ = bus;
        }

        #[test]
        fn private_bus_activation_keeps_permission_store_writes_in_fixture() {
            if ![
                "/usr/libexec/xdg-permission-store",
                "/usr/lib/xdg-permission-store",
            ]
            .into_iter()
            .any(|path| std::path::Path::new(path).is_file())
            {
                eprintln!("SKIP live permission-store test: no daemon installed");
                return;
            }
            let home = tempfile::tempdir().expect("permission-store home");
            let Some((address, mut daemon)) = private_bus(Some(home.path())) else {
                eprintln!("SKIP live permission-store test: no usable dbus-daemon on PATH");
                return;
            };
            let client = client_conn(&address).expect("private permission-store bus");
            let store = zbus::block_on(zbus::Proxy::new(
                &client,
                "org.freedesktop.impl.portal.PermissionStore",
                "/org/freedesktop/impl/portal/PermissionStore",
                "org.freedesktop.impl.portal.PermissionStore",
            ))
            .expect("permission-store proxy");
            let result = zbus::block_on(store.call::<&str, _, ()>(
                "SetPermission",
                &(
                    "tuna-fixture-isolation",
                    true,
                    "isolation",
                    "com.example.Fixture",
                    vec!["yes"],
                ),
            ));
            let _ = daemon.kill();
            let _ = daemon.wait();
            result.expect("actual activated permission store persists");
            assert!(
                home.path()
                    .join("flatpak/db/tuna-fixture-isolation")
                    .is_file(),
                "the bus-activated service must write inside the fixture data home"
            );
        }

        /// Real `xdg-desktop-portal` against the live [`LockdownBus`]
        /// edge: with the camera switch disabled, the portal's Camera
        /// interface must deny new sessions with its lockdown error;
        /// with the switch allowed (before and after), the call must
        /// get past the lockdown gate. The gate fires before any
        /// hardware or permission lookup, so no camera is needed.
        /// Skips (loudly) without the portal daemon or a bus daemon.
        #[test]
        fn real_portal_denies_camera_while_disabled_and_readmits_on_restore() {
            let portal = [
                "/usr/libexec/xdg-desktop-portal",
                "/usr/lib/xdg-desktop-portal",
            ]
            .into_iter()
            .find(|path| std::path::Path::new(path).is_file());
            let Some(portal) = portal else {
                eprintln!("SKIP live portal test: no xdg-desktop-portal daemon installed");
                return;
            };
            let home = tempfile::tempdir().expect("portal config dir");
            let Some((address, mut daemon)) = private_bus(Some(home.path())) else {
                eprintln!("SKIP live portal test: no usable dbus-daemon on PATH");
                return;
            };
            let Some(mut bus) = owned_bus(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live portal test: private bus refused connections");
                return;
            };
            let Some(client) = client_conn(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live portal test: private bus refused connections");
                return;
            };

            // Portal configuration only this test's desktop matches:
            // `Lockdown` resolves to the Tuna backend name we own.
            // `.portal` files load from `XDG_DESKTOP_PORTAL_DIR` (the
            // daemon's documented test override); nothing else is
            // visible, so no other backend can answer instead.
            let portals_dir = home.path().join("portals");
            std::fs::create_dir_all(&portals_dir).expect("portal config dir");
            std::fs::write(
                portals_dir.join("tuna-privacylive.portal"),
                "[portal]\nDBusName=org.freedesktop.impl.portal.desktop.tuna\n\
                 Interfaces=org.freedesktop.impl.portal.Lockdown;org.freedesktop.impl.portal.Access;\n\
                 UseIn=tunaprivacylive\n",
            )
            .expect("portal config file");
            let run = home.path().join("run");
            let log_path = home.path().join("xdp.log");
            let log_file = std::fs::File::create(&log_path).expect("portal log file");

            // Start allowed: the portal must get past our gate.
            let backend = MapBackend::default();
            bus.poll(&backend);
            assert_eq!(bus.policy(), PrivacyPolicy::default());

            let mut portal_child = std::process::Command::new(portal)
                .env("DBUS_SESSION_BUS_ADDRESS", &address)
                .env("XDG_DESKTOP_PORTAL_DIR", &portals_dir)
                .env("XDG_DATA_HOME", home.path())
                .env("XDG_CONFIG_HOME", home.path().join("config"))
                .env("XDG_CACHE_HOME", home.path().join("cache"))
                .env("XDG_STATE_HOME", home.path().join("state"))
                .env("XDG_CURRENT_DESKTOP", "tunaprivacylive")
                .env("XDG_RUNTIME_DIR", &run)
                .env("HOME", home.path())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(log_file)
                .spawn()
                .expect("portal daemon spawns");
            let portal_up = wait_for_name(&client, "org.freedesktop.portal.Desktop");
            if !portal_up {
                let _ = portal_child.kill();
                let _ = daemon.kill();
                panic!(
                    "portal daemon never owned its name; log tail: {}",
                    log_tail(&log_path)
                );
            }

            // Allowed: the call reaches past the lockdown gate. It
            // may fail later (no permission backend, no camera) or
            // wait there, but never with the lockdown denial.
            assert!(
                !call_denied_by_lockdown(&address, Duration::from_secs(20)),
                "allowed camera policy reaches past the lockdown gate; log tail: {}",
                log_tail(&log_path)
            );

            // Disabled: deny, promptly and with the exact upstream
            // lockdown error, even though nothing else changed.
            assert!(backend.set_boolean(PRIVACY_SCHEMA, "disable-camera", true));
            bus.poll(&backend);
            assert!(bus.policy().camera_disabled);
            assert!(
                wait_for_lockdown_denial(&address, true),
                "disabled camera policy denies new portal sessions; log tail: {}",
                log_tail(&log_path)
            );

            // Explicit restore: the gate opens again.
            assert!(backend.set_boolean(PRIVACY_SCHEMA, "disable-camera", false));
            bus.poll(&backend);
            assert!(!bus.policy().camera_disabled);
            assert!(
                wait_for_lockdown_denial(&address, false),
                "restored camera policy readmits portal sessions; log tail: {}",
                log_tail(&log_path)
            );

            let _ = portal_child.kill();
            let _ = portal_child.wait();
            let _ = daemon.kill();
            let _ = bus;
        }

        /// True once `name` has an owner on the private bus (20s).
        fn wait_for_name(client: &zbus::Connection, name: &str) -> bool {
            let proxy = zbus::block_on(zbus::Proxy::new(
                client,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
            ))
            .expect("bus proxy");
            for _ in 0..200 {
                let owned: bool =
                    zbus::block_on(proxy.call::<&str, _, bool>("NameHasOwner", &(name,)))
                        .unwrap_or(false);
                if owned {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            false
        }

        /// One `AccessCamera` call from a fresh connection: true
        /// when the portal denies it with the lockdown error. A
        /// timeout reads as past-the-gate (the gate itself never
        /// waits — only the permission/dialog stage behind it does).
        fn call_denied_by_lockdown(address: &str, timeout: Duration) -> bool {
            let (tx, rx) = std::sync::mpsc::channel();
            let address = address.to_owned();
            std::thread::spawn(move || {
                let denied = (|| {
                    let conn = client_conn(&address)?;
                    let proxy = zbus::block_on(zbus::Proxy::new(
                        &conn,
                        "org.freedesktop.portal.Desktop",
                        "/org/freedesktop/portal/desktop",
                        "org.freedesktop.portal.Camera",
                    ))
                    .ok()?;
                    let options = std::collections::HashMap::<String, zbus::OwnedVariant>::new();
                    match zbus::block_on(
                        proxy.call::<&str, _, (u32, zbus::OwnedObjectPath)>(
                            "AccessCamera",
                            &(options,),
                        ),
                    ) {
                        Ok(_) => Some(false),
                        Err(e) => Some(format!("{e:?}").contains("Camera access disabled")),
                    }
                })();
                let _ = tx.send(denied);
            });
            // A dropped call (no connection, no proxy) is a harness
            // failure, not a denial: fail the test loudly.
            match rx.recv_timeout(timeout) {
                Ok(Some(denied)) => denied,
                Ok(None) => panic!("portal test call could not reach the Camera interface"),
                Err(_) => false,
            }
        }

        /// Poll `AccessCamera` until the lockdown verdict matches
        /// `denied` (the portal caches our properties until its
        /// `PropertiesChanged` lands). Rounds are paced so the
        /// portal's loop can dispatch the signal between calls;
        /// instant rounds would all sample the stale cache.
        fn wait_for_lockdown_denial(address: &str, denied: bool) -> bool {
            for round in 0..20 {
                if round > 0 {
                    std::thread::sleep(Duration::from_millis(500));
                }
                if call_denied_by_lockdown(address, Duration::from_secs(5)) == denied {
                    return true;
                }
            }
            false
        }

        /// Last bytes of the portal log for failure context.
        fn log_tail(path: &std::path::Path) -> String {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            let mut start = text.len().saturating_sub(2048);
            while !text.is_char_boundary(start) {
                start += 1;
            }
            text[start..].to_owned()
        }

        #[test]
        fn second_publisher_loses_the_backend_name() {
            let Some((address, mut daemon)) = private_bus(None) else {
                eprintln!("SKIP live lockdown test: no usable dbus-daemon on PATH");
                return;
            };
            let Some(first) = owned_bus(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live lockdown test: private bus refused connections");
                return;
            };
            let mut second = LockdownBus::new();
            assert!(
                !second.connect(Some(&address)),
                "a taken backend name reads as no publisher"
            );

            let _ = daemon.kill();
            let _ = first;
        }
    }
}
