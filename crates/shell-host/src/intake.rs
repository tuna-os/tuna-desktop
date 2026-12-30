//! Notification intake: the `org.freedesktop.Notifications` bus edge.
//!
//! The shell owns the desktop-notifications name (a Tuna Desktop session runs
//! no other daemon, so nothing fights for it) and files wire arrivals
//! into the shared [`NotificationCenter`]. Banner presses route back
//! through [`NotificationBus::invoke_action`] and
//! [`NotificationBus::dismiss_banner`], which report to the sending app
//! as `ActionInvoked` / `NotificationClosed` signals, and a reply typed
//! into a banner through [`NotificationBus::reply`] as
//! `NotificationReplied`.
//!
//! The core ([`NotificationCenter`], queueing, paint) is wire-free. This
//! D-Bus edge mirrors [`WatcherBus`](crate::watcher::WatcherBus): the
//! owner calls [`NotificationBus::ensure`] until it connects, and a taken
//! name (or no bus) reads as no intake — never a hang. Method calls
//! run on the zbus runtime (zbus's helper thread, or the owner's thread
//! while it is inside `zbus::block_on`). `Notify` is filed on the owner's GLib
//! main context when it names one ([`NotificationBus::deliver_in`]),
//! because filing consults a policy store that may use GSettings; other
//! calls go straight into the shared center. Each then runs the
//! [`NotificationBus::on_change`] callback so the owner can redraw
//! without polling the center.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gio::glib;
use zbus::object_server::SignalEmitter;

use crate::gtk_notifications::{
    AppLookup, AppOpener, GtkNotifications, GTK_NOTIFICATIONS_NAME, GTK_NOTIFICATIONS_PATH,
};
use crate::notification_image::image_hint;
use crate::notifications::{
    GtkOrigin, Incoming, NotificationAction, NotificationCenter, NotificationError, Sound, Thread,
    Urgency,
};

/// Well-known notifications name (freedesktop Desktop Notifications).
pub const NOTIFICATIONS_NAME: &str = "org.freedesktop.Notifications";
/// Fixed object path for the notifications bus object.
pub const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

/// `NotificationClosed` reason for a notification its app closed with
/// `CloseNotification` (GNOME's `SOURCE_CLOSED`).
const CLOSED_BY_CALL: u32 = 3;

/// The action key a sender offers to take a typed reply, and the
/// capability that says the shell does (KDE Plasma's extension of the
/// specification, which GNOME lacks). The reply goes back as
/// `NotificationReplied`.
pub const INLINE_REPLY: &str = "inline-reply";

/// Pair a freedesktop `actions` list (`[id, label, ...]`) into
/// invokable actions. A trailing odd entry carries no label and is
/// dropped.
fn pair_actions(actions: &[String]) -> Vec<NotificationAction> {
    actions
        .chunks(2)
        .filter_map(|pair| match pair {
            [id, label] => Some(NotificationAction {
                id: id.clone(),
                label: label.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// A hint's value with D-Bus's variant layer removed. `a{sv}` wraps
/// every value once, and converting the wrapper directly misreads it
/// as a mistype — which silently dropped every desktop-entry, urgency
/// and sound hint on real notifications.
fn hint_value(
    hints: &HashMap<String, zbus::OwnedVariant>,
    key: &str,
) -> Option<zbus::Variant<'static>> {
    let value = zbus::Variant::from(hints.get(key)?.clone());
    match value {
        zbus::Variant::Variant(inner) => Some(*inner),
        value => Some(value),
    }
}

/// Urgency from the `urgency` hint byte (0 low, 1 normal, 2
/// critical). A missing or mistyped hint reads as normal.
fn urgency_hint(hints: &HashMap<String, zbus::OwnedVariant>) -> Urgency {
    let level: Option<u8> = hint_value(hints, "urgency").and_then(|v| u8::try_from(v).ok());
    match level {
        Some(0) => Urgency::Low,
        Some(2..=u8::MAX) => Urgency::Critical,
        _ => Urgency::Normal,
    }
}

/// A string hint, empty when absent or mistyped.
fn string_hint(hints: &HashMap<String, zbus::OwnedVariant>, key: &str) -> String {
    hint_value(hints, key)
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_default()
}

/// The sound a notification asks for, as notificationDaemon.js 51 reads
/// it (`new MessageTray.Sound(soundFile, hints['sound-name'])`):
/// `sound-name` and `sound-file`, the name winning when both are set.
/// GNOME reads no `suppress-sound`; it only plays what a sender names.
fn sound_hints(hints: &HashMap<String, zbus::OwnedVariant>) -> Sound {
    Sound {
        name: string_hint(hints, "sound-name"),
        file: string_hint(hints, "sound-file"),
    }
}

/// `x-gnome-privacy-scope` is `system` (notificationDaemon.js: anything
/// else, or nothing, is the user scope).
fn system_scope_hint(hints: &HashMap<String, zbus::OwnedVariant>) -> bool {
    string_hint(hints, "x-gnome-privacy-scope") == "system"
}

/// The `resident` hint: the notification outlives its actions. GNOME reads
/// it by JavaScript truthiness (`!!hints.resident`), so a number that is
/// not zero counts as well as `true`.
fn truthy_hint(hints: &HashMap<String, zbus::OwnedVariant>, key: &str) -> bool {
    match hint_value(hints, key) {
        Some(zbus::Variant::Bool(on)) => on,
        Some(zbus::Variant::U8(n)) => n != 0,
        Some(zbus::Variant::I32(n)) => n != 0,
        Some(zbus::Variant::U32(n)) => n != 0,
        _ => false,
    }
}

/// The conversation the notification belongs to: Tuna's `x-tuna-thread`
/// hint, told apart by the standard `category`. A category alone names
/// none.
fn thread_hint(hints: &HashMap<String, zbus::OwnedVariant>) -> Option<Thread> {
    Thread::new(
        string_hint(hints, "category"),
        string_hint(hints, "x-tuna-thread"),
    )
}

fn resident_hint(hints: &HashMap<String, zbus::OwnedVariant>) -> bool {
    truthy_hint(hints, "resident")
}

/// Run after a wire call changed the center (on a zbus thread).
pub type OnChange = Arc<dyn Fn() + Send + Sync>;

/// The `org.freedesktop.Notifications` object: wire calls become
/// center mutations. Banner-side presses never arrive here as method
/// calls — they go through [`NotificationBus`], which mutates and
/// then emits the matching signal.
struct Notifications {
    center: Arc<Mutex<NotificationCenter>>,
    on_change: Option<OnChange>,
    /// Where `Notify` is filed (`None`: on the zbus thread).
    deliver_in: Option<glib::MainContext>,
}

#[derive(Default)]
struct NotifyCall {
    app_name: String,
    replaces_id: u32,
    app_icon: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    hints: HashMap<String, zbus::OwnedVariant>,
    sender_pid: Option<u32>,
}

impl Notifications {
    fn changed(&self) {
        if let Some(on_change) = &self.on_change {
            on_change();
        }
    }

    async fn file_notify(&self, call: NotifyCall) -> u32 {
        // Decoded and stored without the center's lock, which the shell
        // paints under.
        let icons = self.center.lock().ok().and_then(|c| c.icon_dir());
        let picture = image_hint(&call.hints, icons.clone());
        // The source's notification policy (GNOME Settings) decides
        // whether it is filed at all, its banner and its sound.
        let incoming = Incoming {
            app: call.app_name,
            icon: call.app_icon,
            title: call.summary,
            body: call.body,
            markup: true,
            actions: pair_actions(&call.actions),
            urgency: urgency_hint(&call.hints),
            replaces_id: (call.replaces_id != 0).then_some(call.replaces_id as u64),
            desktop_entry: string_hint(&call.hints, "desktop-entry"),
            sound: sound_hints(&call.hints),
            system_scope: system_scope_hint(&call.hints),
            image: picture
                .as_ref()
                .map(|picture| picture.image.clone())
                .unwrap_or_default(),
            gtk: None,
            thread: thread_hint(&call.hints),
            resident: resident_hint(&call.hints),
            transient: truthy_hint(&call.hints, "transient"),
            sender_pid: call.sender_pid,
        };
        drop(call.hints);
        let center = self.center.clone();
        let file = move || {
            center
                .lock()
                .map(|mut center| {
                    if let Some(picture) = &picture {
                        picture.restore(icons);
                    }
                    center.deliver(incoming)
                })
                .unwrap_or(0) as u32
        };
        // The reply waits for the filing, so the sender's next call
        // (and a settings read) sees its registration.
        let id = match &self.deliver_in {
            Some(context) => context.spawn(async move { file() }).await.unwrap_or(0),
            None => file(),
        };
        self.changed();
        id
    }
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    /// File a notification; returns the store id (also the outward
    /// id the app uses to replace or close it). A poisoned center
    /// reads as id zero, which no real notification carries.
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, zbus::OwnedVariant>,
        _expire_timeout: i32,
    ) -> u32 {
        let sender_pid = match header.sender() {
            Some(sender) => match zbus::fdo::DBusProxy::new(conn).await {
                Ok(dbus) => dbus
                    .get_connection_unix_process_id(sender.to_owned().into())
                    .await
                    .ok(),
                Err(_) => None,
            },
            None => None,
        };
        self.file_notify(NotifyCall {
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            hints,
            sender_pid,
        })
        .await
    }

    /// The app closed its notification: as GNOME 51's
    /// `notification.destroy(SOURCE_CLOSED)`, it leaves the banner and
    /// the list, and the app hears `NotificationClosed` with reason 3.
    /// Unknown ids are ignored: the notification is already gone.
    async fn close_notification(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: u32,
    ) {
        let closed = self
            .center
            .lock()
            .map(|mut center| center.close(id as u64))
            .unwrap_or(false);
        if !closed {
            return;
        }
        self.changed();
        if let Err(e) = Self::notification_closed(&emitter, id, CLOSED_BY_CALL).await {
            eprintln!("tuna-shell-host: notification signal NotificationClosed failed: {e}");
        }
    }

    /// Server capabilities: banner actions, queue persistence and, as
    /// notificationDaemon.js 51 lists them, `body-markup`
    /// ([`crate::body_markup`]) and `sound` (banners play their
    /// `sound-name` or `sound-file`). `x-tuna-thread`, in the
    /// specification's form for vendor capabilities, says that the hint
    /// of that name groups a conversation ([`thread_hint`]).
    /// [`INLINE_REPLY`] is Tuna's too: GNOME takes no typed reply.
    fn get_capabilities(&self) -> Vec<String> {
        vec![
            "actions".to_owned(),
            "body-markup".to_owned(),
            INLINE_REPLY.to_owned(),
            "persistence".to_owned(),
            "sound".to_owned(),
            "x-tuna-thread".to_owned(),
        ]
    }

    /// Mandatory in the notification spec; libnotify asks for it before
    /// every `Notify` (gnome-shell notificationDaemon.js
    /// `GetServerInformation` answers spec version 1.2).
    fn get_server_information(&self) -> (String, String, String, String) {
        (
            "tuna-shell".to_owned(),
            "Tuna".to_owned(),
            env!("CARGO_PKG_VERSION").to_owned(),
            "1.2".to_owned(),
        )
    }

    /// Banner press fired an action key (emitted by
    /// [`NotificationBus::invoke_action`]).
    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: String,
    ) -> zbus::Result<()>;

    /// A reply was typed into a banner (emitted by
    /// [`NotificationBus::reply`]).
    #[zbus(signal)]
    async fn notification_replied(
        emitter: &SignalEmitter<'_>,
        id: u32,
        text: String,
    ) -> zbus::Result<()>;

    /// A banner left the queue (emitted by
    /// [`NotificationBus::dismiss_banner`]).
    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;
}

/// D-Bus edge behind the notification center: owns the
/// notifications role when the name is free. The served object and
/// the panel share one center, so wire arrivals show up in banners
/// without a copy.
pub struct NotificationBus {
    conn: Option<zbus::Connection>,
    center: Arc<Mutex<NotificationCenter>>,
    on_change: Option<OnChange>,
    deliver_in: Option<glib::MainContext>,
    /// Finds the app behind an `org.gtk.Notifications` app id.
    lookup: AppLookup,
    /// Mints the activation token an activated app gets.
    token: Option<TokenSource>,
    /// Falls back to opening the app when `ActivateAction` sees `ServiceUnknown`.
    open_app: Option<AppOpener>,
}

/// Mints an XDG activation token for the app (by id) a notification
/// activates.
pub type TokenSource = Box<dyn Fn(&str) -> Option<String>>;

/// What a successful [`NotificationBus::invoke_action`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invoked {
    /// Reported to the sender as freedesktop `ActionInvoked`.
    Freedesktop,
    /// An `org.gtk.Notifications` notification's action: the app was
    /// activated, or with `open_app` the shell should open it
    /// (GNOME's `source.open()`). The shell then hides the overview and
    /// closes the calendar, as GNOME does after either.
    Gtk { app_id: String, open_app: bool },
}

impl NotificationBus {
    /// Disconnected edge over a shared center;
    /// [`NotificationBus::ensure`] connects.
    pub fn new(center: Arc<Mutex<NotificationCenter>>) -> Self {
        Self {
            conn: None,
            center,
            on_change: None,
            deliver_in: None,
            lookup: Arc::new(crate::gtk_notifications::system_app),
            token: None,
            open_app: None,
        }
    }

    /// Look `org.gtk.Notifications` app ids up with `lookup` instead of
    /// the installed desktop files (tests). Set before
    /// [`NotificationBus::ensure`].
    pub fn app_lookup(&mut self, lookup: AppLookup) {
        self.lookup = lookup;
    }

    /// Mint an activation token for each app a notification activates
    /// (GNOME's `global.create_app_launch_context()`).
    pub fn activation_tokens(&mut self, token: TokenSource) {
        self.token = Some(token);
    }

    /// Open `app_id` (from a worker thread) when an `org.gtk.Notifications`
    /// `app.` action fails with `ServiceUnknown` because the app owns no
    /// bus name and has no D-Bus activation.
    pub fn on_open_app(&mut self, open_app: impl Fn(&str) + Send + Sync + 'static) {
        self.open_app = Some(Arc::new(open_app));
    }

    /// Run `on_change` (on a zbus thread) after every wire call that
    /// changed the center. Set before [`NotificationBus::ensure`]: the
    /// served object takes it when it connects.
    pub fn on_change(&mut self, on_change: impl Fn() + Send + Sync + 'static) {
        self.on_change = Some(Arc::new(on_change));
    }

    /// File `Notify` calls on whichever thread iterates `context`,
    /// replying once filed. Required when the center's policy store
    /// uses GSettings ([`GioPolicyStore`](crate::notification_policy::GioPolicyStore)),
    /// which is only safe there. Set before [`NotificationBus::ensure`].
    pub fn deliver_in(&mut self, context: glib::MainContext) {
        self.deliver_in = Some(context);
    }

    /// Whether the edge is connected and owns the notifications name.
    pub fn connected(&self) -> bool {
        self.conn.is_some()
    }

    /// The shared center behind the edge (the panel paints from it).
    pub fn center(&self) -> Arc<Mutex<NotificationCenter>> {
        self.center.clone()
    }

    /// Connect the session bus, serve the notifications object, and
    /// take the notifications name without queueing. Returns true
    /// while we own the role. A taken name (or no bus) reads as no
    /// intake: banners stay empty and nothing else changes.
    pub fn ensure(&mut self) -> bool {
        self.connect(None)
    }

    /// Serve over an explicit bus address (`None` means the session
    /// bus). Tests point this at a private daemon; production passes
    /// `None` through [`NotificationBus::ensure`].
    fn connect(&mut self, address: Option<&str>) -> bool {
        if self.conn.is_some() {
            return true;
        }
        let builder = match address {
            Some(address) => zbus::connection::Builder::address(address),
            None => zbus::connection::Builder::session(),
        };
        let notifications = Notifications {
            center: self.center.clone(),
            on_change: self.on_change.clone(),
            deliver_in: self.deliver_in.clone(),
        };
        let gtk = GtkNotifications {
            center: self.center.clone(),
            on_change: self.on_change.clone(),
            deliver_in: self.deliver_in.clone(),
            lookup: self.lookup.clone(),
        };
        let builder = builder
            .serve_at(NOTIFICATIONS_PATH, notifications)
            .serve_at(GTK_NOTIFICATIONS_PATH, gtk);
        let conn = match zbus::block_on(builder.build()) {
            Ok(conn) => conn,
            Err(e) => {
                eprintln!("tuna-shell-host: notification connect failed: {e}");
                return false;
            }
        };
        let reply = zbus::block_on(conn.request_name_with_flags(
            NOTIFICATIONS_NAME,
            zbus::fdo::RequestNameFlags::DO_NOT_QUEUE,
        ));
        match reply {
            Ok(zbus::fdo::RequestNameReply::PrimaryOwner) => {
                // GNOME owns org.gtk.Notifications with REPLACE: an
                // earlier owner that allows replacement gives it up.
                match zbus::block_on(conn.request_name_with_flags(
                    GTK_NOTIFICATIONS_NAME,
                    zbus::fdo::RequestNameFlags::REPLACE_EXISTING,
                )) {
                    Ok(zbus::fdo::RequestNameReply::PrimaryOwner)
                    | Ok(zbus::fdo::RequestNameReply::AlreadyOwner) => {}
                    Ok(other) => eprintln!(
                        "tuna-shell-host: {GTK_NOTIFICATIONS_NAME} taken ({other:?}), queued"
                    ),
                    Err(e) => {
                        eprintln!("tuna-shell-host: {GTK_NOTIFICATIONS_NAME} request failed: {e}")
                    }
                }
                self.conn = Some(conn);
                true
            }
            Ok(other) => {
                eprintln!("tuna-shell-host: notifications name taken ({other:?}), intake off");
                false
            }
            Err(e) => {
                eprintln!("tuna-shell-host: notifications name request failed: {e}");
                false
            }
        }
    }

    /// Banner press on an action row: invoke the key once, then tell
    /// the app which key fired. Replay-guarded by the center — a
    /// second press of the same key fails without emitting, so the
    /// app's callback fires exactly once.
    ///
    /// An `org.gtk.Notifications` notification's key activates its app
    /// instead, as GNOME's `_activateAction` does (see
    /// [`crate::gtk_notifications`]).
    pub fn invoke_action(&self, id: u32, action: &str) -> Result<Invoked, NotificationError> {
        let origin = {
            let mut center = self
                .center
                .lock()
                .map_err(|_| NotificationError::UnknownNotification)?;
            center.invoke_action(id as u64, action)?;
            center
                .history()
                .iter()
                .find(|n| n.id == id as u64)
                .and_then(|n| n.gtk().cloned())
        };
        let Some(origin) = origin else {
            self.emit_action_invoked(id, action);
            return Ok(Invoked::Freedesktop);
        };
        self.activate_gtk(origin, action, None)
    }

    /// Activate an `org.gtk.Notifications` notification's `action`, already
    /// spent, with the text typed for a `reply` button.
    fn activate_gtk(
        &self,
        origin: GtkOrigin,
        action: &str,
        reply: Option<&str>,
    ) -> Result<Invoked, NotificationError> {
        let activation = crate::gtk_notifications::activation(&origin, action)
            .ok_or(NotificationError::UnknownAction)?;
        let token = self.token.as_ref().and_then(|token| token(&origin.app_id));
        let open_app = match self.conn.as_ref() {
            Some(conn) => crate::gtk_notifications::activate(
                conn,
                &origin,
                activation,
                reply,
                token,
                self.open_app.clone(),
            ),
            None => activation == crate::gtk_notifications::GtkActivation::OpenApp,
        };
        Ok(Invoked::Gtk {
            app_id: origin.app_id,
            open_app,
        })
    }

    /// Send the reply typed for a notification's `action`: spend the
    /// action, which dismisses the banner, then tell the app the text.
    /// Replay-guarded like [`NotificationBus::invoke_action`]. An action
    /// that takes no reply is refused unspent.
    ///
    /// The freedesktop [`INLINE_REPLY`] action is reported as
    /// `NotificationReplied` instead of `ActionInvoked`. An
    /// `org.gtk.Notifications` reply button activates its app like any
    /// button, with the text added
    /// ([`crate::gtk_notifications::REPLY_PURPOSE`]).
    pub fn reply(&self, id: u32, action: &str, text: &str) -> Result<Invoked, NotificationError> {
        let origin = {
            let mut center = self
                .center
                .lock()
                .map_err(|_| NotificationError::UnknownNotification)?;
            let origin = center
                .history()
                .iter()
                .find(|n| n.id == id as u64)
                .ok_or(NotificationError::UnknownNotification)?
                .gtk()
                .cloned();
            let takes_reply = match &origin {
                Some(origin) => origin.takes_reply(action),
                None => action == INLINE_REPLY,
            };
            if !takes_reply {
                return Err(NotificationError::UnknownAction);
            }
            center.invoke_action(id as u64, action)?;
            // A resident notification's banner survives its actions, but
            // not a reply: the field it was typed in is done.
            center.dismiss(id as u64)?;
            origin
        };
        let Some(origin) = origin else {
            self.emit_notification_replied(id, text);
            return Ok(Invoked::Freedesktop);
        };
        self.activate_gtk(origin, action, Some(text))
    }

    /// Banner dismissal: drop the banner, then tell the app why it
    /// closed (2 dismissed by the user, 1 expired, 3 closed by a
    /// `CloseNotification` call, 4 undefined).
    ///
    /// `org.gtk.Notifications` has no closed signal: GNOME tells such an
    /// app nothing.
    pub fn dismiss_banner(&self, id: u32, reason: u32) -> Result<(), NotificationError> {
        let gtk = {
            let mut center = self
                .center
                .lock()
                .map_err(|_| NotificationError::UnknownNotification)?;
            center.dismiss(id as u64)?;
            center
                .history()
                .iter()
                .any(|n| n.id == id as u64 && n.gtk().is_some())
        };
        if !gtk {
            self.emit_notification_closed(id, reason);
        }
        Ok(())
    }

    /// Broadcast `ActionInvoked` for a banner press. Emission never
    /// fails the press it reports: a dead bus logs and the center
    /// mutation still stands.
    fn emit_action_invoked(&self, id: u32, action: &str) {
        let Some(conn) = self.conn.as_ref() else {
            return;
        };
        if let Err(e) = zbus::block_on(conn.emit_signal(
            None::<&str>,
            NOTIFICATIONS_PATH,
            NOTIFICATIONS_NAME,
            "ActionInvoked",
            &(id, action.to_owned()),
        )) {
            eprintln!("tuna-shell-host: notification signal ActionInvoked failed: {e}");
        }
    }

    /// Broadcast `NotificationReplied` for a typed reply. Same
    /// log-and-keep-mutation rule as
    /// [`NotificationBus::emit_action_invoked`]; the text is never logged.
    fn emit_notification_replied(&self, id: u32, text: &str) {
        let Some(conn) = self.conn.as_ref() else {
            return;
        };
        if let Err(e) = zbus::block_on(conn.emit_signal(
            None::<&str>,
            NOTIFICATIONS_PATH,
            NOTIFICATIONS_NAME,
            "NotificationReplied",
            &(id, text),
        )) {
            eprintln!("tuna-shell-host: notification signal NotificationReplied failed: {e}");
        }
    }

    /// Broadcast `NotificationClosed` for a banner dismissal. Same
    /// log-and-keep-mutation rule as
    /// [`NotificationBus::emit_action_invoked`].
    fn emit_notification_closed(&self, id: u32, reason: u32) {
        let Some(conn) = self.conn.as_ref() else {
            return;
        };
        if let Err(e) = zbus::block_on(conn.emit_signal(
            None::<&str>,
            NOTIFICATIONS_PATH,
            NOTIFICATIONS_NAME,
            "NotificationClosed",
            &(id, reason),
        )) {
            eprintln!("tuna-shell-host: notification signal NotificationClosed failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_markup_is_advertised_and_read() {
        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let daemon = Notifications {
            center: center.clone(),
            on_change: None,
            deliver_in: None,
        };
        assert!(daemon.get_capabilities().iter().any(|c| c == "body-markup"));
        zbus::block_on(daemon.file_notify(NotifyCall {
            app_name: "Chat".to_owned(),
            summary: "Hello".to_owned(),
            body: "<b>Ada</b> <blink>".to_owned(),
            ..Default::default()
        }));
        let center = center.lock().unwrap();
        let n = &center.history()[0];
        assert_eq!(n.body_pango(), "<b>Ada</b> &lt;blink&gt;");
        assert_eq!(n.body_text(), "Ada <blink>");
    }

    /// The capability list, whole: a sender decides what to send by it.
    #[test]
    fn capabilities_list_what_a_sender_may_use() {
        let daemon = Notifications {
            center: Arc::new(Mutex::new(NotificationCenter::new())),
            on_change: None,
            deliver_in: None,
        };
        assert_eq!(
            daemon.get_capabilities(),
            [
                "actions",
                "body-markup",
                "inline-reply",
                "persistence",
                "sound",
                "x-tuna-thread",
            ]
        );
    }

    /// A typed reply reaches the sender once as `NotificationReplied`,
    /// with its text as typed, and takes the banner away. Over a
    /// peer-to-peer connection, so it needs no bus daemon.
    #[test]
    fn a_reply_reaches_the_sender_once_as_notification_replied() {
        use futures_lite::{future, StreamExt};

        let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let (shell, app) = zbus::block_on(future::try_zip(
            zbus::connection::Builder::unix_stream(ours)
                .server(zbus::Guid::generate())
                .p2p()
                .build(),
            zbus::connection::Builder::unix_stream(theirs).p2p().build(),
        ))
        .expect("peer connection");
        let mut signals = zbus::MessageStream::from(&app);

        let center = Arc::new(Mutex::new(NotificationCenter::new()));
        let mut bus = NotificationBus::new(center.clone());
        bus.conn = Some(shell);
        let file = |key: &str| {
            center.lock().unwrap().deliver(Incoming {
                app: "Chat".to_owned(),
                title: "Ada".to_owned(),
                actions: pair_actions(&[key.to_owned(), "Reply".to_owned()]),
                ..Default::default()
            }) as u32
        };
        let plain = file("open");
        let id = file(INLINE_REPLY);

        assert_eq!(
            bus.reply(plain, INLINE_REPLY, "hi"),
            Err(NotificationError::UnknownAction),
            "only a notification that offers a reply takes one"
        );
        assert_eq!(
            bus.reply(id, INLINE_REPLY, "On my way, 5 min ☕"),
            Ok(Invoked::Freedesktop)
        );
        let msg = zbus::block_on(signals.next())
            .expect("a signal arrives")
            .expect("the signal decodes");
        assert_eq!(
            msg.header().member().map(|m| m.as_str()),
            Some("NotificationReplied")
        );
        assert_eq!(
            msg.header().interface().map(|i| i.as_str()),
            Some(NOTIFICATIONS_NAME)
        );
        let body: (u32, String) = msg.body().deserialize().expect("reply signal body");
        assert_eq!(body, (id, "On my way, 5 min ☕".to_owned()));
        assert!(
            center
                .lock()
                .unwrap()
                .banners()
                .iter()
                .all(|n| n.id != id as u64),
            "a reply dismisses the banner"
        );

        // Sent twice, it is told once: the next signal is another one's.
        assert_eq!(
            bus.reply(id, INLINE_REPLY, "again"),
            Err(NotificationError::ActionReplayed)
        );
        bus.dismiss_banner(plain, 2)
            .expect("the other banner closes");
        let msg = zbus::block_on(signals.next())
            .expect("a signal arrives")
            .expect("the signal decodes");
        assert_eq!(
            msg.header().member().map(|m| m.as_str()),
            Some("NotificationClosed")
        );
    }

    #[test]
    fn actions_pair_id_with_label_and_drop_a_trailing_odd_entry() {
        let paired = pair_actions(&[
            "default".to_owned(),
            "Open".to_owned(),
            "later".to_owned(),
            "Remind me".to_owned(),
            "dangling".to_owned(),
        ]);
        assert_eq!(
            paired,
            vec![
                NotificationAction {
                    id: "default".to_owned(),
                    label: "Open".to_owned(),
                },
                NotificationAction {
                    id: "later".to_owned(),
                    label: "Remind me".to_owned(),
                },
            ]
        );
        assert!(pair_actions(&[]).is_empty());
    }

    #[test]
    fn urgency_hint_maps_the_byte_and_defaults_to_normal() {
        use zbus::{OwnedVariant, Variant};

        let hinted = |byte: u8| {
            let mut hints = HashMap::new();
            hints.insert(
                "urgency".to_owned(),
                Variant::U8(byte).try_to_owned().expect("hint value"),
            );
            urgency_hint(&hints)
        };
        assert_eq!(hinted(0), Urgency::Low);
        assert_eq!(hinted(1), Urgency::Normal);
        assert_eq!(hinted(2), Urgency::Critical);
        assert_eq!(hinted(9), Urgency::Critical);
        assert_eq!(urgency_hint(&HashMap::new()), Urgency::Normal);
        let mut mistyped = HashMap::new();
        mistyped.insert("urgency".to_owned(), OwnedVariant::from(true));
        assert_eq!(urgency_hint(&mistyped), Urgency::Normal);
    }

    /// Hints as D-Bus delivers them: every `a{sv}` value wrapped once
    /// in a variant. The readers must see through the wrapper, or real
    /// notifications lose urgency, app identity and sound.
    fn wrapped_hints(
        pairs: &[(&str, zbus::Variant<'static>)],
    ) -> HashMap<String, zbus::OwnedVariant> {
        use zbus::Variant;

        pairs
            .iter()
            .map(|(key, value)| {
                let wrapped = Variant::Variant(Box::new(value.clone()))
                    .try_to_owned()
                    .expect("hint value");
                (key.to_string(), wrapped)
            })
            .collect()
    }

    #[test]
    fn hints_read_through_the_dbus_variant_layer() {
        use zbus::Variant;

        let hints = wrapped_hints(&[
            ("urgency", Variant::U8(2)),
            ("desktop-entry", Variant::from("tuna-proof-notes")),
            ("sound-name", Variant::from("message-new-instant")),
            ("sound-file", Variant::from("/usr/share/sounds/proof.oga")),
            ("suppress-sound", Variant::Bool(true)),
            ("x-gnome-privacy-scope", Variant::from("system")),
            ("resident", Variant::Bool(true)),
        ]);
        assert_eq!(urgency_hint(&hints), Urgency::Critical);
        assert_eq!(string_hint(&hints, "desktop-entry"), "tuna-proof-notes");
        // GNOME 51 reads both sound hints and no suppress-sound.
        let sound = sound_hints(&hints);
        assert_eq!(
            (sound.name.as_str(), sound.file.as_str()),
            ("message-new-instant", "/usr/share/sounds/proof.oga")
        );
        assert!(system_scope_hint(&hints));
        assert!(resident_hint(&hints));
        assert!(resident_hint(&wrapped_hints(&[(
            "resident",
            Variant::I32(1)
        )])));

        let hints = wrapped_hints(&[("sound-name", Variant::from("message-new-instant"))]);
        assert_eq!(sound_hints(&hints).name, "message-new-instant");
        assert!(sound_hints(&hints).file.is_empty());

        let hints = wrapped_hints(&[
            ("urgency", Variant::U8(0)),
            ("x-gnome-privacy-scope", Variant::from("user")),
            ("resident", Variant::Bool(false)),
        ]);
        assert_eq!(urgency_hint(&hints), Urgency::Low);
        assert_eq!(string_hint(&hints, "desktop-entry"), "");
        assert!(sound_hints(&hints).is_empty());
        assert!(!system_scope_hint(&hints));
        assert!(!resident_hint(&hints));
        assert!(!resident_hint(&wrapped_hints(&[])));
    }

    #[test]
    fn a_conversation_needs_an_x_tuna_thread_hint() {
        use zbus::Variant;

        let read = |pairs: &[(&str, Variant<'static>)]| {
            thread_hint(&wrapped_hints(pairs)).map(|t| (t.category, t.id))
        };
        let category = ("category", Variant::from("im.received"));
        let id = ("x-tuna-thread", Variant::from("room-7"));
        assert_eq!(
            read(&[category.clone(), id.clone()]),
            Some(("im.received".to_owned(), "room-7".to_owned()))
        );
        assert_eq!(
            read(std::slice::from_ref(&id)),
            Some((String::new(), "room-7".to_owned()))
        );
        assert_eq!(read(&[]), None);
        assert_eq!(read(std::slice::from_ref(&category)), None);
        assert_eq!(
            read(&[category.clone(), ("x-tuna-thread", Variant::from(""))]),
            None
        );
        assert_eq!(
            read(&[category.clone(), ("x-tuna-thread", Variant::U8(7))]),
            None
        );
        let long = "t".repeat(crate::notifications::MAX_NAME_BYTES + 1);
        assert_eq!(
            read(&[category, ("x-tuna-thread", Variant::from(long.clone()))]),
            None
        );
        assert_eq!(read(&[("category", Variant::from(long)), id]), None);
    }

    #[test]
    fn conversations_are_advertised_and_filed() {
        use zbus::Variant;

        let daemon = Notifications {
            center: Arc::new(Mutex::new(NotificationCenter::new())),
            on_change: None,
            deliver_in: None,
        };
        assert!(daemon
            .get_capabilities()
            .iter()
            .any(|c| c == "x-tuna-thread"));
        zbus::block_on(daemon.file_notify(NotifyCall {
            app_name: "Chat".to_owned(),
            summary: "Hello".to_owned(),
            hints: wrapped_hints(&[("x-tuna-thread", Variant::from("room-7"))]),
            ..Default::default()
        }));
        let center = daemon.center.lock().unwrap();
        assert_eq!(
            center.history()[0].thread(),
            Thread::new(String::new(), "room-7".to_owned()).as_ref()
        );
    }

    /// The image hints reach the card's image through `Notify`; a
    /// replacement updates or clears it and its old file goes.
    #[test]
    fn notify_files_the_image_hint_and_a_replacement_updates_it() {
        use zbus::Variant;

        let dir = tempfile::tempdir().expect("tempdir");
        let mut center = NotificationCenter::new();
        center.icon_dir_override = Some(dir.path().to_owned());
        let daemon = Notifications {
            center: Arc::new(Mutex::new(center)),
            on_change: None,
            deliver_in: None,
        };
        let notify = |replaces: u32, hints: &[(&str, Variant<'static>)]| {
            let id = zbus::block_on(daemon.file_notify(NotifyCall {
                app_name: "Chat".into(),
                replaces_id: replaces,
                app_icon: "chat-app".into(),
                summary: "Sender".into(),
                body: "Hello".into(),
                hints: wrapped_hints(hints),
                ..Default::default()
            }));
            let center = daemon.center.lock().unwrap();
            let newest = center.history().back().unwrap();
            assert_eq!(newest.id, u64::from(id));
            (id, newest.image().to_owned())
        };
        let pixel = |v: u8| Variant::from((1i32, 1i32, 3i32, false, 8i32, 3i32, vec![v; 3]));
        let files = || std::fs::read_dir(dir.path()).unwrap().count();

        let (id, first) = notify(0, &[("image-data", pixel(1))]);
        assert!(std::path::Path::new(&first).is_file());
        assert_eq!(notify(id, &[("image-data", pixel(1))]), (id, first.clone()));
        assert!(std::path::Path::new(&first).is_file(), "same picture");
        let (_, second) = notify(id, &[("image-data", pixel(2))]);
        assert_ne!(first, second);
        assert_eq!(files(), 1, "the replaced picture is gone");
        assert_eq!(
            notify(id, &[("image-path", Variant::from("face-smile"))]).1,
            "face-smile"
        );
        assert_eq!(files(), 0);
        notify(id, &[("image-data", pixel(3))]);
        assert_eq!(notify(id, &[]).1, "", "no hint clears it");
        assert_eq!(files(), 0);
        assert_eq!(notify(0, &[("image-data", Variant::U8(1))]).1, "");
    }

    /// Live stubs over a private session bus: a stub client speaks
    /// the freedesktop `Notify` shape to the real [`NotificationBus`]
    /// edge and listens for its signals. Each test owns its daemon
    /// and address, so no session-bus name is touched and parallel
    /// tests never share a bus. Skips (loudly) when no bus daemon
    /// is available.
    mod live_bus {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        use futures_lite::StreamExt;

        use super::super::{Invoked, NotificationBus, NOTIFICATIONS_NAME, NOTIFICATIONS_PATH};
        use crate::notification_policy::{AppPrefs, GlobalPrefs, PolicyStore};
        use crate::notifications::{NotificationCenter, NotificationError, Urgency};
        use gio::glib;

        /// Private bus daemon plus its address, or `None` when no
        /// daemon is usable (the caller skips the test).
        fn private_bus() -> Option<(String, std::process::Child)> {
            let mut child = std::process::Command::new("dbus-daemon")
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

        fn shared_center() -> Arc<Mutex<NotificationCenter>> {
            Arc::new(Mutex::new(NotificationCenter::new()))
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

        /// Take the notifications role on the private bus, retrying
        /// while the daemon starts listening.
        fn owned_bus(
            center: Arc<Mutex<NotificationCenter>>,
            address: &str,
        ) -> Option<NotificationBus> {
            owned_bus_with(NotificationBus::new(center), address)
        }

        fn owned_bus_with(mut bus: NotificationBus, address: &str) -> Option<NotificationBus> {
            for _ in 0..50 {
                if bus.connect(Some(address)) {
                    return Some(bus);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            None
        }

        fn notify_proxy(client: &zbus::Connection) -> Option<zbus::Proxy<'_>> {
            zbus::block_on(zbus::Proxy::new(
                client,
                NOTIFICATIONS_NAME,
                NOTIFICATIONS_PATH,
                NOTIFICATIONS_NAME,
            ))
            .ok()
        }

        /// Stub `Notify`: full freedesktop shape, empty hints.
        fn stub_notify(proxy: &zbus::Proxy<'_>, actions: Vec<String>) -> u32 {
            use std::collections::HashMap;
            use zbus::OwnedVariant;

            let hints: HashMap<String, OwnedVariant> = HashMap::new();
            zbus::block_on(proxy.call::<&str, _, u32>(
                "Notify",
                &(
                    "stub-app".to_owned(),
                    0u32,
                    String::new(),
                    "Hello".to_owned(),
                    "A stub notification".to_owned(),
                    actions,
                    hints,
                    0i32,
                ),
            ))
            .expect("stub Notify reaches the intake")
        }

        /// Subscribe to one intake signal before triggering it, so
        /// the emission cannot race the subscription.
        fn subscribe(client: &zbus::Connection, member: &str) -> zbus::MessageStream {
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface(NOTIFICATIONS_NAME)
                .member(member)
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
        fn stub_notify_shows_a_banner_and_close_notification_dismisses_it() {
            let Some((address, mut daemon)) = private_bus() else {
                eprintln!("SKIP live notification test: no usable dbus-daemon on PATH");
                return;
            };
            let center = shared_center();
            let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mut bus = NotificationBus::new(center.clone());
            {
                let changes = changes.clone();
                bus.on_change(move || {
                    changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                });
            }
            assert!(!bus.connected());
            let Some(bus) = owned_bus_with(bus, &address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return;
            };
            let Some(client) = client_conn(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return;
            };
            let Some(proxy) = notify_proxy(&client) else {
                let _ = daemon.kill();
                panic!("intake proxy builds on a private bus");
            };

            let caps: Vec<String> =
                zbus::block_on(proxy.call::<&str, _, Vec<String>>("GetCapabilities", &()))
                    .expect("stub GetCapabilities reaches the intake");
            assert_eq!(
                caps,
                vec![
                    "actions".to_owned(),
                    "body-markup".to_owned(),
                    "inline-reply".to_owned(),
                    "persistence".to_owned(),
                    "sound".to_owned(),
                    "x-tuna-thread".to_owned()
                ]
            );

            let info: (String, String, String, String) =
                zbus::block_on(proxy.call("GetServerInformation", &()))
                    .expect("libnotify's GetServerInformation reaches the intake");
            assert_eq!(info.3, "1.2", "spec version as gnome-shell answers");

            let id = stub_notify(&proxy, vec!["default".to_owned(), "Open".to_owned()]);
            assert_ne!(id, 0, "intake returns a live notification id");
            assert_eq!(
                changes.load(std::sync::atomic::Ordering::SeqCst),
                1,
                "a wire Notify wakes the owner"
            );
            assert!(bus.connected());
            let banners = center
                .lock()
                .expect("center lock")
                .banners()
                .iter()
                .map(|n| n.id)
                .collect::<Vec<_>>();
            assert_eq!(banners, vec![id as u64], "stub Notify shows a banner");
            assert_eq!(
                center.lock().expect("center lock").banners()[0].pending_actions(),
                vec!["default"],
                "wire actions land on the banner"
            );

            let mut closed = subscribe(&client, "NotificationClosed");
            zbus::block_on(proxy.call::<&str, _, ()>("CloseNotification", &(id,)))
                .expect("stub CloseNotification reaches the intake");
            assert!(
                center.lock().expect("center lock").banners().is_empty(),
                "CloseNotification dismisses the banner"
            );
            assert!(
                center.lock().expect("center lock").history().is_empty(),
                "CloseNotification takes it off the list (GNOME's SOURCE_CLOSED, #1601)"
            );
            assert_eq!(
                changes.load(std::sync::atomic::Ordering::SeqCst),
                2,
                "a wire CloseNotification wakes the owner"
            );
            let msg = zbus::block_on(closed.next())
                .expect("close signal arrives")
                .expect("close signal decodes");
            let (got_id, got_reason): (u32, u32) =
                msg.body().deserialize().expect("close signal body");
            assert_eq!(
                (got_id, got_reason),
                (id, 3),
                "closed by a CloseNotification call"
            );

            // Closing it again (or any unknown id) changes nothing.
            zbus::block_on(proxy.call::<&str, _, ()>("CloseNotification", &(id,)))
                .expect("repeat CloseNotification reaches the intake");
            assert_eq!(
                changes.load(std::sync::atomic::Ordering::SeqCst),
                2,
                "an unknown id wakes nobody"
            );

            let _ = daemon.kill();
            let _ = bus;
        }

        #[test]
        fn default_action_press_fires_the_stub_callback_exactly_once() {
            let Some((address, mut daemon)) = private_bus() else {
                eprintln!("SKIP live notification test: no usable dbus-daemon on PATH");
                return;
            };
            let center = shared_center();
            let Some(bus) = owned_bus(center.clone(), &address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return;
            };
            let Some(client) = client_conn(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return;
            };
            let Some(proxy) = notify_proxy(&client) else {
                let _ = daemon.kill();
                panic!("intake proxy builds on a private bus");
            };

            let id = stub_notify(&proxy, vec!["default".to_owned(), "Open".to_owned()]);
            let mut invoked = subscribe(&client, "ActionInvoked");

            // Banner-side press: the default row invokes once.
            bus.invoke_action(id, "default")
                .expect("banner press invokes the default action");
            let msg = zbus::block_on(invoked.next())
                .expect("action signal arrives")
                .expect("action signal decodes");
            let (got_id, got_key): (u32, String) =
                msg.body().deserialize().expect("action signal body");
            assert_eq!((got_id, got_key.as_str()), (id, "default"));

            // A second press of the same key is a replay: it fails
            // without emitting, so the stub callback fires once.
            assert_eq!(
                bus.invoke_action(id, "default"),
                Err(NotificationError::ActionReplayed)
            );
            assert!(
                center.lock().expect("center lock").banners().is_empty(),
                "invoke dismisses the banner"
            );

            let _ = daemon.kill();
        }

        #[test]
        fn close_press_tells_the_stub_its_notification_closed() {
            let Some((address, mut daemon)) = private_bus() else {
                eprintln!("SKIP live notification test: no usable dbus-daemon on PATH");
                return;
            };
            let center = shared_center();
            let Some(bus) = owned_bus(center.clone(), &address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return;
            };
            let Some(client) = client_conn(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return;
            };
            let Some(proxy) = notify_proxy(&client) else {
                let _ = daemon.kill();
                panic!("intake proxy builds on a private bus");
            };

            let id = stub_notify(&proxy, Vec::new());
            let mut closed = subscribe(&client, "NotificationClosed");

            // Banner-side dismiss affordance: user-dismissed (2).
            bus.dismiss_banner(id, 2).expect("banner press dismisses");
            let msg = zbus::block_on(closed.next())
                .expect("close signal arrives")
                .expect("close signal decodes");
            let (got_id, got_reason): (u32, u32) =
                msg.body().deserialize().expect("close signal body");
            assert_eq!((got_id, got_reason), (id, 2));
            assert!(
                center.lock().expect("center lock").banners().is_empty(),
                "close press clears the banner"
            );

            let _ = daemon.kill();
        }

        #[test]
        fn notify_records_dbus_sender_unix_process_id() {
            let Some((address, mut daemon)) = private_bus() else {
                eprintln!("SKIP live notification test: no usable dbus-daemon on PATH");
                return;
            };
            let center = shared_center();
            let Some(bus) = owned_bus(center.clone(), &address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return;
            };
            let Some(client) = client_conn(&address) else {
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return;
            };
            let Some(proxy) = notify_proxy(&client) else {
                let _ = daemon.kill();
                panic!("intake proxy builds on a private bus");
            };

            let id = stub_notify(&proxy, Vec::new());
            let pid = center
                .lock()
                .expect("center lock")
                .history()
                .iter()
                .find(|n| n.id == u64::from(id))
                .and_then(|n| n.sender_pid());
            assert_eq!(pid, Some(std::process::id()));

            let _ = bus;
            let _ = daemon.kill();
        }

        /// A policy store that reports which thread each call ran on.
        struct ThreadStore(std::sync::mpsc::Sender<std::thread::ThreadId>);

        impl ThreadStore {
            fn seen(&self) {
                let _ = self.0.send(std::thread::current().id());
            }
        }

        impl PolicyStore for ThreadStore {
            fn app_for(&self, _desktop_entry: &str, app_name: &str) -> Option<String> {
                self.seen();
                Some(app_name.to_owned())
            }
            fn global(&self) -> GlobalPrefs {
                self.seen();
                GlobalPrefs::default()
            }
            fn app(&self, _app_id: &str) -> AppPrefs {
                self.seen();
                AppPrefs::default()
            }
            fn register(&self, _app_id: &str) {
                self.seen();
            }
        }

        /// GSettings is only safe on the thread iterating its main
        /// context (GLib's keyfile backend reloads there, unlocked):
        /// every policy call a wire `Notify` makes runs on the
        /// delivery context's thread, and the reply waits for it.
        #[test]
        fn notify_files_on_the_delivery_context_thread() {
            let Some((address, mut daemon)) = private_bus() else {
                eprintln!("SKIP live notification test: no usable dbus-daemon on PATH");
                return;
            };
            let (seen, calls) = std::sync::mpsc::channel();
            let center = shared_center();
            center
                .lock()
                .expect("center lock")
                .set_policy(Arc::new(ThreadStore(seen)));
            let context = glib::MainContext::new();
            let main_loop = glib::MainLoop::new(Some(&context), false);
            let owner = {
                let main_loop = main_loop.clone();
                std::thread::spawn(move || main_loop.run())
            };
            let mut bus = NotificationBus::new(center.clone());
            bus.deliver_in(context);
            let Some(bus) = owned_bus_with(bus, &address) else {
                main_loop.quit();
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return;
            };
            let Some(client) = client_conn(&address) else {
                main_loop.quit();
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return;
            };
            let Some(proxy) = notify_proxy(&client) else {
                main_loop.quit();
                let _ = daemon.kill();
                panic!("intake proxy builds on a private bus");
            };

            let id = stub_notify(&proxy, Vec::new());
            assert_ne!(id, 0, "intake returns a live notification id");
            let banners = center
                .lock()
                .expect("center lock")
                .banners()
                .iter()
                .map(|n| n.id)
                .collect::<Vec<_>>();
            assert_eq!(banners, vec![id as u64], "the reply follows the filing");
            let seen: Vec<_> = calls.try_iter().collect();
            assert!(!seen.is_empty(), "filing consults the policy store");
            assert!(
                seen.iter().all(|thread| *thread == owner.thread().id()),
                "every policy call runs on the delivery context's thread"
            );

            main_loop.quit();
            owner.join().expect("delivery thread");
            let _ = daemon.kill();
            let _ = bus;
        }

        /// A GApplication's `org.freedesktop.Application`, recording each
        /// `ActivateAction` (name, parameter count, first string or u32
        /// parameter, activation token).
        struct StubApp {
            calls: std::sync::mpsc::Sender<(String, Vec<zbus::OwnedVariant>, Option<String>)>,
        }

        #[zbus::interface(name = "org.freedesktop.Application")]
        impl StubApp {
            fn activate_action(
                &self,
                name: String,
                parameter: Vec<zbus::OwnedVariant>,
                platform_data: std::collections::HashMap<String, zbus::OwnedVariant>,
            ) {
                let token = platform_data
                    .get("activation-token")
                    .and_then(|v| String::try_from(v.clone()).ok());
                let _ = self.calls.send((name, parameter, token));
            }
        }

        struct FailingApp {
            calls: std::sync::mpsc::Sender<String>,
        }

        #[zbus::interface(name = "org.freedesktop.Application")]
        impl FailingApp {
            fn activate_action(
                &self,
                name: String,
                _parameter: Vec<zbus::OwnedVariant>,
                _platform_data: std::collections::HashMap<String, zbus::OwnedVariant>,
            ) -> zbus::fdo::Result<()> {
                let _ = self.calls.send(name);
                Err(zbus::fdo::Error::Failed("action failed".into()))
            }
        }

        fn gtk_wrap(v: zbus::Variant<'static>) -> zbus::OwnedVariant {
            zbus::Variant::Variant(Box::new(v))
                .try_to_owned()
                .expect("owned variant")
        }

        fn gtk_button(
            label: &str,
            action: &str,
            target: zbus::Variant<'static>,
        ) -> zbus::Variant<'static> {
            let mut b: std::collections::HashMap<String, zbus::OwnedVariant> =
                std::collections::HashMap::new();
            b.insert(
                "label".into(),
                gtk_wrap(zbus::Variant::from(label.to_owned())),
            );
            b.insert(
                "action".into(),
                gtk_wrap(zbus::Variant::from(action.to_owned())),
            );
            b.insert("target".into(), gtk_wrap(target));
            zbus::Variant::from(b)
        }

        fn gtk_notification(
            title: &str,
            default_action: Option<(&str, zbus::Variant<'static>)>,
            buttons: Vec<zbus::Variant<'static>>,
        ) -> std::collections::HashMap<String, zbus::OwnedVariant> {
            let mut n = std::collections::HashMap::new();
            n.insert(
                "title".to_owned(),
                gtk_wrap(zbus::Variant::from(title.to_owned())),
            );
            n.insert(
                "body".to_owned(),
                gtk_wrap(zbus::Variant::from("body".to_owned())),
            );
            n.insert(
                "priority".to_owned(),
                gtk_wrap(zbus::Variant::from("high".to_owned())),
            );
            if let Some((action, target)) = default_action {
                n.insert(
                    "default-action".to_owned(),
                    gtk_wrap(zbus::Variant::from(action.to_owned())),
                );
                n.insert("default-action-target".to_owned(), gtk_wrap(target));
            }
            if !buttons.is_empty() {
                n.insert(
                    "buttons".to_owned(),
                    gtk_wrap(zbus::Variant::Array(zbus::wire::Array::from(buttons))),
                );
            }
            n
        }

        struct GtkBusSetup {
            address: String,
            daemon: std::process::Child,
            center: Arc<Mutex<NotificationCenter>>,
            bus: NotificationBus,
            client: zbus::Connection,
            opened: std::sync::mpsc::Receiver<String>,
        }

        fn gtk_bus_setup(
            known_apps: &'static [(&'static str, &'static str)],
        ) -> Option<GtkBusSetup> {
            use crate::gtk_notifications::SourceApp;

            let Some((address, mut daemon)) = private_bus() else {
                eprintln!("SKIP live notification test: no usable dbus-daemon on PATH");
                return None;
            };
            let center = shared_center();
            let mut bus = NotificationBus::new(center.clone());
            bus.app_lookup(Arc::new(move |app_id: &str| {
                known_apps
                    .iter()
                    .find(|(id, _)| *id == app_id)
                    .map(|(_, name)| SourceApp {
                        name: (*name).to_owned(),
                        icon: Some(app_id.to_owned()),
                    })
            }));
            bus.activation_tokens(Box::new(|_| Some("token-42".to_owned())));
            let (open_tx, opened) = std::sync::mpsc::channel();
            bus.on_open_app(move |app_id: &str| {
                let _ = open_tx.send(app_id.to_owned());
            });
            let (Some(bus), Some(client)) = (owned_bus_with(bus, &address), client_conn(&address))
            else {
                let _ = daemon.kill();
                eprintln!("SKIP live notification test: private bus refused connections");
                return None;
            };
            Some(GtkBusSetup {
                address,
                daemon,
                center,
                bus,
                client,
                opened,
            })
        }

        fn gtk_proxy(client: &zbus::Connection) -> zbus::Proxy<'_> {
            use crate::gtk_notifications::{GTK_NOTIFICATIONS_NAME, GTK_NOTIFICATIONS_PATH};

            zbus::block_on(zbus::Proxy::new(
                client,
                GTK_NOTIFICATIONS_NAME,
                GTK_NOTIFICATIONS_PATH,
                GTK_NOTIFICATIONS_NAME,
            ))
            .expect("org.gtk.Notifications is owned")
        }

        #[test]
        fn gtk_notifications_file_activate_and_remove_like_gnome_shell() {
            use crate::gtk_notifications::GTK_NOTIFICATIONS_NAME;
            use std::collections::HashMap;
            use zbus::{OwnedVariant, Variant};

            let Some(mut setup) = gtk_bus_setup(&[("org.example.Notes", "Notes")]) else {
                return;
            };
            // The app, running and owning its id, as GApplication does.
            let (calls, called) = std::sync::mpsc::channel();
            let app = zbus::block_on(
                zbus::connection::Builder::address(setup.address.as_str())
                    .name("org.example.Notes")
                    .serve_at("/org/example/Notes", StubApp { calls })
                    .build(),
            )
            .expect("stub app connects");
            let gtk = gtk_proxy(&setup.client);
            let notification = |title: &str| {
                gtk_notification(
                    title,
                    None,
                    vec![
                        gtk_button("Reply", "app.reply", Variant::from("thread-7".to_owned())),
                        gtk_button("Snooze", "snooze", Variant::U32(5)),
                    ],
                )
            };

            // An app without a desktop file is refused, as GNOME refuses it.
            let refused = zbus::block_on(gtk.call::<&str, _, ()>(
                "AddNotification",
                &("org.example.Missing", "n1", notification("Lost")),
            ))
            .expect_err("unknown apps are refused");
            match refused {
                zbus::Error::MethodError(name, Some(text), _) => {
                    assert_eq!(name.as_str(), "org.gtk.Notifications.Error.InvalidApp");
                    assert_eq!(
                        text,
                        "The app by ID \"org.example.Missing\" could not be found"
                    );
                }
                other => panic!("expected InvalidApp, got {other:?}"),
            }
            assert!(setup.center.lock().unwrap().history().is_empty());

            zbus::block_on(gtk.call::<&str, _, ()>(
                "AddNotification",
                &("org.example.Notes", "n1", notification("First")),
            ))
            .expect("AddNotification files");
            // The same id replaces it: one notification, the new text.
            zbus::block_on(gtk.call::<&str, _, ()>(
                "AddNotification",
                &("org.example.Notes", "n1", notification("Second")),
            ))
            .expect("AddNotification replaces");
            let id = {
                let center = setup.center.lock().unwrap();
                assert_eq!(center.history().len(), 1, "the same id replaces");
                let n = &center.history()[0];
                assert_eq!((n.app(), n.summary()), ("Notes", "Second"));
                assert_eq!(n.desktop_entry(), "org.example.Notes");
                assert_eq!(n.urgency, Urgency::High);
                assert_eq!(center.banners().len(), 1, "a banner shows");
                assert_eq!(
                    center.gtk_notification("org.example.Notes", "n1"),
                    Some(n.id)
                );
                n.id as u32
            };

            // The app. button activates the app's action, with its target
            // and an activation token.
            assert_eq!(
                setup.bus.invoke_action(id, "button-0"),
                Ok(Invoked::Gtk {
                    app_id: "org.example.Notes".into(),
                    open_app: false
                })
            );
            let (name, params, token) = called
                .recv_timeout(Duration::from_secs(10))
                .expect("ActivateAction reaches the app");
            assert_eq!(name, "reply");
            assert_eq!(params.len(), 1);
            assert_eq!(String::try_from(params[0].clone()).unwrap(), "thread-7");
            assert_eq!(token.as_deref(), Some("token-42"));

            // Any other action is ActionInvoked, which the portal hears.
            let mut invoked = {
                let rule = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .interface(GTK_NOTIFICATIONS_NAME)
                    .member("ActionInvoked")
                    .build()
                    .expect("signal rule");
                zbus::block_on(zbus::MessageStream::for_match_rule(
                    rule,
                    &setup.client,
                    std::num::NonZeroUsize::new(8),
                ))
                .expect("signal subscription")
            };
            assert!(setup.bus.invoke_action(id, "button-1").is_ok());
            let message = zbus::block_on(async { invoked.next().await })
                .expect("ActionInvoked emitted")
                .expect("signal message");
            let (app_id, nid, action, params, platform): (
                String,
                String,
                String,
                Vec<OwnedVariant>,
                HashMap<String, OwnedVariant>,
            ) = message.body().deserialize().expect("ActionInvoked body");
            assert_eq!(
                (app_id.as_str(), nid.as_str(), action.as_str()),
                ("org.example.Notes", "n1", "snooze")
            );
            assert_eq!(u32::try_from(params[0].clone()).unwrap(), 5);
            assert_eq!(
                String::try_from(platform["activation-token"].clone()).unwrap(),
                "token-42"
            );
            assert_eq!(
                setup.bus.invoke_action(id, "button-1"),
                Err(NotificationError::ActionReplayed),
                "single use, as every banner action"
            );
            // No default action: the shell opens the app.
            assert_eq!(
                setup.bus.invoke_action(id, "default"),
                Ok(Invoked::Gtk {
                    app_id: "org.example.Notes".into(),
                    open_app: true
                })
            );
            assert!(
                setup.opened.try_recv().is_err(),
                "running app and synchronous OpenApp do not fire fallback"
            );

            zbus::block_on(
                gtk.call::<&str, _, ()>("RemoveNotification", &("org.example.Notes", "n1")),
            )
            .expect("RemoveNotification");
            assert!(setup.center.lock().unwrap().history().is_empty(), "removed");
            drop(app);
            let _ = setup.daemon.kill();
        }

        /// A reply button's text follows the portal's documented layout:
        /// after the target for an `app.` action, after the target and the
        /// platform data for any other.
        #[test]
        fn a_gtk_reply_button_sends_its_text_once_after_the_target() {
            use crate::gtk_notifications::{GTK_NOTIFICATIONS_NAME, REPLY_PURPOSE};
            use crate::intake::INLINE_REPLY;
            use std::collections::HashMap;
            use zbus::{OwnedVariant, Variant};

            let Some(mut setup) = gtk_bus_setup(&[
                ("org.example.Chat", "Chat"),
                ("org.example.NoOwner", "No Owner"),
            ]) else {
                return;
            };
            let (calls, called) = std::sync::mpsc::channel();
            let app = zbus::block_on(
                zbus::connection::Builder::address(setup.address.as_str())
                    .name("org.example.Chat")
                    .serve_at("/org/example/Chat", StubApp { calls })
                    .build(),
            )
            .expect("stub app connects");
            let button = |action: &str, target: Option<&str>, purpose: Option<&str>| {
                let mut b: HashMap<String, OwnedVariant> = HashMap::new();
                for (key, text) in [
                    ("label", Some("Reply")),
                    ("action", Some(action)),
                    ("target", target),
                    ("purpose", purpose),
                ] {
                    if let Some(text) = text {
                        b.insert(key.into(), gtk_wrap(Variant::from(text.to_owned())));
                    }
                }
                Variant::from(b)
            };
            let gtk = gtk_proxy(&setup.client);
            let file = |app_id: &str| {
                let payload = gtk_notification(
                    "Lunch?",
                    None,
                    vec![
                        button("app.reply", Some("thread-7"), Some(REPLY_PURPOSE)),
                        button("app.reply", None, Some(REPLY_PURPOSE)),
                        button("reply", Some("thread-7"), Some(REPLY_PURPOSE)),
                        button("reply", None, Some(REPLY_PURPOSE)),
                        button("app.mute", None, None),
                    ],
                );
                zbus::block_on(
                    gtk.call::<&str, _, ()>("AddNotification", &(app_id, "n1", payload)),
                )
                .expect("AddNotification files");
                setup
                    .center
                    .lock()
                    .unwrap()
                    .gtk_notification(app_id, "n1")
                    .expect("notification id") as u32
            };
            let id = file("org.example.Chat");
            let texts = |params: &[OwnedVariant]| {
                params
                    .iter()
                    .map(|p| String::try_from(p.clone()).expect("a string"))
                    .collect::<Vec<_>>()
            };
            let sent = Ok(Invoked::Gtk {
                app_id: "org.example.Chat".into(),
                open_app: false,
            });

            for key in ["button-4", "button-5", "default", INLINE_REPLY] {
                assert_eq!(
                    setup.bus.reply(id, key, "hi"),
                    Err(NotificationError::UnknownAction),
                    "{key} takes no reply"
                );
            }
            for (key, parameter) in [
                ("button-0", vec!["thread-7", "On my way ☕"]),
                ("button-1", vec!["On my way ☕"]),
            ] {
                assert_eq!(setup.bus.reply(id, key, "On my way ☕"), sent);
                let (name, params, token) = called
                    .recv_timeout(Duration::from_secs(10))
                    .expect("ActivateAction reaches the app");
                assert_eq!(name, "reply");
                assert_eq!(texts(&params), parameter);
                assert_eq!(token.as_deref(), Some("token-42"));
            }
            assert_eq!(
                setup.bus.reply(id, "button-0", "again"),
                Err(NotificationError::ActionReplayed)
            );
            assert!(called.recv_timeout(Duration::from_millis(100)).is_err());

            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface(GTK_NOTIFICATIONS_NAME)
                .member("ActionInvoked")
                .build()
                .expect("signal rule");
            let mut invoked = zbus::block_on(zbus::MessageStream::for_match_rule(
                rule,
                &setup.client,
                std::num::NonZeroUsize::new(8),
            ))
            .expect("signal subscription");
            for (key, target) in [("button-2", Some("thread-7")), ("button-3", None)] {
                assert_eq!(setup.bus.reply(id, key, "On my way ☕"), sent);
                assert_eq!(
                    setup.bus.reply(id, key, "again"),
                    Err(NotificationError::ActionReplayed)
                );
                let message = zbus::block_on(async { invoked.next().await })
                    .expect("ActionInvoked emitted")
                    .expect("signal message");
                let (app_id, nid, action, mut params, platform): (
                    String,
                    String,
                    String,
                    Vec<OwnedVariant>,
                    HashMap<String, OwnedVariant>,
                ) = message.body().deserialize().expect("ActionInvoked body");
                assert_eq!(
                    (app_id.as_str(), nid.as_str(), action.as_str()),
                    ("org.example.Chat", "n1", "reply")
                );
                let text = params.pop().expect("the text");
                assert_eq!(texts(&[text]), ["On my way ☕"]);
                let data = params.pop().expect("the platform data");
                assert_eq!(data.value_signature().to_string(), "a{sv}");
                let data = HashMap::<String, OwnedVariant>::try_from(data).expect("a{sv}");
                for data in [data, platform] {
                    assert_eq!(
                        String::try_from(data["activation-token"].clone()).unwrap(),
                        "token-42"
                    );
                }
                assert_eq!(texts(&params), target.into_iter().collect::<Vec<_>>());
            }

            // An app that is not on the bus is opened, as for any button.
            let id = file("org.example.NoOwner");
            assert!(setup.bus.reply(id, "button-0", "hi").is_ok());
            assert_eq!(
                setup.opened.recv_timeout(Duration::from_secs(10)),
                Ok("org.example.NoOwner".to_owned())
            );
            drop(app);
            let _ = setup.daemon.kill();
        }

        #[test]
        fn gtk_notifications_open_app_when_action_owner_is_missing() {
            let Some(mut setup) = gtk_bus_setup(&[("org.example.NoOwner", "No Owner")]) else {
                return;
            };
            let gtk = gtk_proxy(&setup.client);
            let payload = gtk_notification(
                "No Owner",
                Some(("app.open", zbus::Variant::U32(42))),
                vec![gtk_button(
                    "Reply",
                    "app.reply",
                    zbus::Variant::from("thread-7".to_owned()),
                )],
            );
            zbus::block_on(
                gtk.call::<&str, _, ()>("AddNotification", &("org.example.NoOwner", "n1", payload)),
            )
            .expect("AddNotification files");
            let id = setup
                .center
                .lock()
                .unwrap()
                .gtk_notification("org.example.NoOwner", "n1")
                .expect("notification id") as u32;

            // Button app. action with no bus owner falls back to opening the app.
            assert_eq!(
                setup.bus.invoke_action(id, "button-0"),
                Ok(Invoked::Gtk {
                    app_id: "org.example.NoOwner".into(),
                    open_app: false,
                })
            );
            assert_eq!(
                setup.opened.recv_timeout(Duration::from_secs(10)),
                Ok("org.example.NoOwner".to_owned()),
                "ServiceUnknown falls back to opening the app"
            );
            assert_eq!(
                setup.bus.invoke_action(id, "button-0"),
                Err(NotificationError::ActionReplayed),
                "consumed action key cannot fire twice"
            );

            // Default app. action with no bus owner falls back too.
            assert_eq!(
                setup.bus.invoke_action(id, "default"),
                Ok(Invoked::Gtk {
                    app_id: "org.example.NoOwner".into(),
                    open_app: false,
                })
            );
            assert_eq!(
                setup.opened.recv_timeout(Duration::from_secs(10)),
                Ok("org.example.NoOwner".to_owned()),
                "default app. action with no owner falls back to opening the app"
            );
            assert_eq!(
                setup.bus.invoke_action(id, "default"),
                Err(NotificationError::ActionReplayed),
                "consumed default key cannot fire twice"
            );
            assert!(
                setup.opened.try_recv().is_err(),
                "no duplicate fallback calls"
            );

            let _ = setup.daemon.kill();
        }

        #[test]
        fn gtk_notifications_failing_running_app_action_does_not_open_app() {
            let Some(mut setup) = gtk_bus_setup(&[
                ("org.example.Failing", "Failing"),
                ("org.example.NoOwner", "No Owner"),
            ]) else {
                return;
            };
            let (calls, failed_calls) = std::sync::mpsc::channel();
            let failing_app = zbus::block_on(
                zbus::connection::Builder::address(setup.address.as_str())
                    .name("org.example.Failing")
                    .serve_at("/org/example/Failing", FailingApp { calls })
                    .build(),
            )
            .expect("failing app connects");
            let gtk = gtk_proxy(&setup.client);
            for (app_id, nid) in [
                ("org.example.Failing", "n-fail"),
                ("org.example.NoOwner", "n-missing"),
            ] {
                let payload =
                    gtk_notification(nid, Some(("app.open", zbus::Variant::U32(42))), Vec::new());
                zbus::block_on(gtk.call::<&str, _, ()>("AddNotification", &(app_id, nid, payload)))
                    .expect("AddNotification files");
            }
            let fail_id = setup
                .center
                .lock()
                .unwrap()
                .gtk_notification("org.example.Failing", "n-fail")
                .expect("failing id") as u32;
            let missing_id = setup
                .center
                .lock()
                .unwrap()
                .gtk_notification("org.example.NoOwner", "n-missing")
                .expect("missing id") as u32;

            assert_eq!(
                setup.bus.invoke_action(fail_id, "default"),
                Ok(Invoked::Gtk {
                    app_id: "org.example.Failing".into(),
                    open_app: false,
                })
            );
            assert_eq!(
                failed_calls.recv_timeout(Duration::from_secs(10)),
                Ok("open".to_owned()),
                "running app still receives ActivateAction"
            );
            assert_eq!(
                setup.bus.invoke_action(missing_id, "default"),
                Ok(Invoked::Gtk {
                    app_id: "org.example.NoOwner".into(),
                    open_app: false,
                })
            );
            assert_eq!(
                setup.opened.recv_timeout(Duration::from_secs(10)),
                Ok("org.example.NoOwner".to_owned()),
                "only ServiceUnknown triggers the open-app fallback"
            );
            assert!(
                setup
                    .opened
                    .recv_timeout(Duration::from_millis(100))
                    .is_err(),
                "running app's non-ServiceUnknown error must not open the app"
            );

            drop(failing_app);
            let _ = setup.daemon.kill();
        }
    }
}
