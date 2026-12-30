//! `org.gtk.Notifications`: GNOME Shell 51's `GtkNotificationDaemon`
//! (js/ui/notificationDaemon.js).
//!
//! GApplication's GNOME backend (`g_application_send_notification` while
//! the name is owned) and xdg-desktop-portal-gnome's Notification portal
//! (every sandboxed app's notifications) both send here, never to
//! `org.freedesktop.Notifications`. Without an owner every one of them is
//! lost (#1531).
//!
//! As in GNOME:
//! - `AddNotification(app_id, id, notification)` files under the app whose
//!   `<app_id>.desktop` is installed; an invalid or unknown app id fails
//!   with `org.gtk.Notifications.Error.InvalidApp`. The source is the
//!   app's name and icon, its policy the app's (GNOME Settings, #348),
//!   so Do Not Disturb, the per-app switches and the lock screen apply
//!   unchanged. A second notification with the same id replaces the
//!   first (GNOME destroys it and adds the new one, with a new banner).
//! - `priority` (`low`, `normal`, `high`, `urgent`) sets the urgency, else
//!   the older `urgent` boolean; `icon` is a serialized `GIcon`; the
//!   server stamps the time.
//! - The default action and the buttons: an `app.` action is activated
//!   through the app's `org.freedesktop.Application.ActivateAction`
//!   (D-Bus activating it when it is not running); any other name is
//!   reported as `ActionInvoked` on this interface, which is how
//!   xdg-desktop-portal-gnome hears a portal notification's actions. A
//!   notification without a default action opens its app.
//! - A button whose `purpose` is [`REPLY_PURPOSE`] takes a typed reply (a
//!   Tuna addition, docs/parity/P-EX-18.md), sent the same way with the
//!   text last in the parameter array.
//! - `RemoveNotification(app_id, id)` takes it away.
//!
//! Where Tuna differs, documented in docs/parity/P-NT-06.md: GNOME 51 plays
//! no sound for these, and neither does Tuna for the portal's `default`;
//! a `("file", path)` sound plays like a freedesktop `sound-file`, and
//! `silent` stays silent. `bytes` icons are written once to the runtime
//! directory (content-addressed) so the shell can draw them; the
//! portal's `file-descriptor` icons never arrive (xdg-desktop-portal-gnome
//! drops the descriptors) and draw nothing, as in GNOME.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use gio::glib;
use zbus::object_server::SignalEmitter;
use zbus::{OwnedVariant, Variant};

use crate::intake::OnChange;
use crate::notifications::{
    gtk_button_key, GtkButton, GtkOrigin, Incoming, NotificationAction, NotificationCenter, Sound,
    Urgency,
};

/// The well-known name GLib and xdg-desktop-portal-gnome send to.
pub const GTK_NOTIFICATIONS_NAME: &str = "org.gtk.Notifications";
/// Its object path.
pub const GTK_NOTIFICATIONS_PATH: &str = "/org/gtk/Notifications";
/// `org.freedesktop.Application`, which `app.` actions go through.
pub const APPLICATION_INTERFACE: &str = "org.freedesktop.Application";
/// The `purpose` of a button that takes a typed reply (the portal's
/// Notification version 2). Any other purpose is a plain button here.
pub const REPLY_PURPOSE: &str = "im.reply-with-text";
/// Biggest `bytes` icon (or freedesktop image hint) written out; a bigger
/// one draws nothing.
pub(crate) const MAX_ICON_BYTES: usize = 4 * 1024 * 1024;

/// What the source shows for an installed app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceApp {
    /// The app's name.
    pub name: String,
    /// Its icon (name or path), if any.
    pub icon: Option<String>,
}

/// Finds the installed app for an app id (`Shell.AppSystem.lookup_app`).
pub type AppLookup = Arc<dyn Fn(&str) -> Option<SourceApp> + Send + Sync>;

/// GNOME's `lookup_app(appId + '.desktop')`: the first application
/// directory holding `<app_id>.desktop` decides, and a `Hidden` entry
/// there masks the app. `NoDisplay` apps still notify.
pub fn system_app(app_id: &str) -> Option<SourceApp> {
    let file = format!("{app_id}.desktop");
    let path = crate::apps::default_app_dirs()
        .into_iter()
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())?;
    let entry = crate::apps::handler_entry_from_file(&path)?;
    Some(SourceApp {
        name: entry.name,
        icon: entry.icon,
    })
}

/// `Gio.Application.id_is_valid`, which GNOME checks first.
pub fn app_id_is_valid(app_id: &str) -> bool {
    gio::Application::id_is_valid(app_id)
}

/// The object path GApplication exports for `app_id`
/// (`g_application_get_dbus_object_path`): `.` becomes `/` and `-`
/// becomes `_`.
pub fn object_path(app_id: &str) -> String {
    format!("/{}", app_id.replace('.', "/").replace('-', "_"))
}

/// A dictionary value with D-Bus's variant layer removed.
fn value(dict: &HashMap<String, OwnedVariant>, key: &str) -> Option<Variant<'static>> {
    let value = Variant::from(dict.get(key)?.clone());
    match value {
        Variant::Variant(inner) => Some(*inner),
        value => Some(value),
    }
}

fn string(dict: &HashMap<String, OwnedVariant>, key: &str) -> Option<String> {
    value(dict, key).and_then(|v| String::try_from(v).ok())
}

/// The variant inside a `v`, or the value itself.
fn unwrap(value: &Variant<'_>) -> Variant<'static> {
    match value {
        Variant::Variant(inner) => unwrap(inner),
        value => value
            .try_to_owned()
            .map(Variant::from)
            .unwrap_or(Variant::U8(0)),
    }
}

/// GNOME's `PRIORITY_URGENCY_MAP`, else the `urgent` boolean.
pub fn urgency(dict: &HashMap<String, OwnedVariant>) -> Urgency {
    if let Some(priority) = string(dict, "priority") {
        return match priority.as_str() {
            "low" => Urgency::Low,
            "high" => Urgency::High,
            "urgent" => Urgency::Critical,
            _ => Urgency::Normal,
        };
    }
    match value(dict, "urgent").and_then(|v| bool::try_from(v).ok()) {
        Some(true) => Urgency::Critical,
        _ => Urgency::Normal,
    }
}

/// The portal's `sound`: `("file", path)` plays that file; `default`
/// and `silent` play nothing (GNOME 51 plays no sound for these).
pub fn sound(dict: &HashMap<String, OwnedVariant>) -> Sound {
    let Some(Variant::Structure(sound)) = value(dict, "sound") else {
        return Sound::default();
    };
    match sound.fields() {
        [Variant::Str(kind), inner] if kind.as_str() == "file" => match unwrap(inner) {
            Variant::Str(path) if path.as_str().starts_with('/') => Sound {
                name: String::new(),
                file: path.as_str().to_owned(),
            },
            _ => Sound::default(),
        },
        _ => Sound::default(),
    }
}

/// Where `bytes` icons are written: `$XDG_RUNTIME_DIR/tuna-shell/notification-icons`.
pub(crate) fn icon_dir() -> Option<PathBuf> {
    Some(
        crate::xdg::runtime_dir()?
            .join("tuna-shell")
            .join("notification-icons"),
    )
}

/// FNV-1a over `bytes`: a stable name for the same picture.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Write a `bytes` icon once under `dir`, returning its path.
pub(crate) fn bytes_icon_in(dir: Option<PathBuf>, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    let dir = dir?;
    let path = dir.join(format!("{:016x}-{}", fnv1a(bytes), bytes.len()));
    if std::fs::read(&path).ok().as_deref() != Some(bytes) {
        std::fs::create_dir_all(&dir).ok()?;
        // Its own temporary name: freedesktop image hints are stored without
        // the center's lock, so two writers may store the same picture.
        static WRITES: AtomicU64 = AtomicU64::new(0);
        let write = WRITES.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("{write}.tmp"));
        let stored = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &path));
        if stored.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
    }
    path.to_str().map(str::to_owned)
}

/// A serialized `GIcon` (`g_icon_serialize`) as the icon string the
/// shell draws: a name, path or URI; empty for none. `bytes` are written
/// under `dir`.
fn icon_in(serialized: &Variant<'_>, dir: Option<PathBuf>) -> String {
    match unwrap(serialized) {
        // `g_icon_new_for_string`: a path, a URI or an icon name.
        Variant::Str(text) => text.as_str().to_owned(),
        Variant::Structure(icon) => match icon.fields() {
            [Variant::Str(kind), inner] => match (kind.as_str(), unwrap(inner)) {
                ("themed", Variant::Array(names)) => names
                    .iter()
                    .find_map(|name| match name {
                        Variant::Str(name) => Some(name.as_str().to_owned()),
                        _ => None,
                    })
                    .unwrap_or_default(),
                ("themed", Variant::Str(name)) => name.as_str().to_owned(),
                ("file", Variant::Str(uri)) => uri.as_str().to_owned(),
                ("bytes", Variant::Array(bytes)) => {
                    if bytes.len() > MAX_ICON_BYTES {
                        return String::new();
                    }
                    let bytes: Option<Vec<u8>> = bytes
                        .iter()
                        .map(|b| match b {
                            Variant::U8(b) => Some(*b),
                            _ => None,
                        })
                        .collect();
                    bytes
                        .and_then(|bytes| bytes_icon_in(dir, &bytes))
                        .unwrap_or_default()
                }
                _ => String::new(),
            },
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// An action target, D-Bus encoded as a variant for the queue file.
/// Targets larger than [`crate::notifications::MAX_NAME_BYTES`] are dropped.
pub fn encode_target(target: &Variant<'_>) -> Option<Vec<u8>> {
    let ctxt = zbus::wire::serialized::Context::new(zbus::wire::LE, 0);
    let wrapped = Variant::Variant(Box::new(unwrap(target)));
    let bytes = zbus::wire::to_bytes(ctxt, &wrapped)
        .ok()
        .map(|data| data.bytes().to_vec())?;
    (bytes.len() <= crate::notifications::MAX_NAME_BYTES).then_some(bytes)
}

/// [`encode_target`] undone.
pub fn decode_target(bytes: &[u8]) -> Option<OwnedVariant> {
    let ctxt = zbus::wire::serialized::Context::new(zbus::wire::LE, 0);
    let data = zbus::wire::serialized::Data::new(bytes, ctxt);
    let (target, _): (Variant<'_>, usize) = data.deserialize().ok()?;
    unwrap(&target).try_to_owned().ok()
}

/// One `AddNotification` as the center files it, a `bytes` icon written
/// under `icons`.
fn incoming(
    app_id: &str,
    id: &str,
    app: &SourceApp,
    notification: &HashMap<String, OwnedVariant>,
    icons: Option<PathBuf>,
) -> Incoming {
    let target = |dict: &HashMap<String, OwnedVariant>, key: &str| {
        value(dict, key).and_then(|v| encode_target(&v))
    };
    let max_buttons = crate::notifications::MAX_ACTIONS.saturating_sub(1);
    // GNOME adds one action per button, labelled, in order.
    let mut actions = vec![NotificationAction {
        id: "default".to_owned(),
        label: String::new(),
    }];
    let mut buttons = Vec::new();
    if let Some(Variant::Array(list)) = value(notification, "buttons") {
        for button in list.iter() {
            if buttons.len() >= max_buttons {
                break;
            }
            let Ok(button) = HashMap::<String, OwnedVariant>::try_from(unwrap(button)) else {
                continue;
            };
            let reply = string(&button, "purpose").as_deref() == Some(REPLY_PURPOSE);
            // The banner names an unlabelled reply button itself.
            let label = string(&button, "label").or_else(|| reply.then(String::new));
            let (Some(label), Some(action)) = (label, string(&button, "action")) else {
                continue;
            };
            if action.len() > crate::notifications::MAX_NAME_BYTES {
                continue;
            }
            actions.push(NotificationAction {
                id: gtk_button_key(buttons.len()),
                label,
            });
            buttons.push(GtkButton {
                action,
                target: target(&button, "target"),
                reply,
            });
        }
    }
    let default_action = string(notification, "default-action")
        .filter(|action| action.len() <= crate::notifications::MAX_NAME_BYTES);
    let default_target = default_action
        .as_ref()
        .and_then(|_| target(notification, "default-action-target"));
    Incoming {
        app: app.name.clone(),
        icon: app.icon.clone().unwrap_or_default(),
        title: string(notification, "title").unwrap_or_default(),
        body: string(notification, "body").unwrap_or_default(),
        markup: false,
        actions,
        urgency: urgency(notification),
        replaces_id: None,
        desktop_entry: app_id.to_owned(),
        sound: sound(notification),
        system_scope: false,
        image: value(notification, "icon")
            .map(|v| icon_in(&v, icons))
            .unwrap_or_default(),
        gtk: Some(GtkOrigin {
            app_id: app_id.to_owned(),
            id: id.to_owned(),
            default_action,
            default_target,
            buttons,
        }),
        // Its conversation is the prefix of the id kept above.
        thread: None,
        // The protocol has no such thing.
        resident: false,
        transient: false,
        sender_pid: None,
    }
}

/// What an action key of a GTK notification does.
#[derive(Debug, Clone, PartialEq)]
pub enum GtkActivation {
    /// `org.freedesktop.Application.ActivateAction(name, [target])`.
    AppAction {
        name: String,
        target: Option<OwnedVariant>,
    },
    /// `ActionInvoked(app_id, id, action, [target], platform_data)`.
    Invoked {
        action: String,
        target: Option<OwnedVariant>,
    },
    /// No default action: open the app.
    OpenApp,
}

/// `GtkNotificationDaemonNotification._activateAction` for `key`
/// (`default`, or [`gtk_button_key`]); `None` for an unknown key.
pub fn activation(origin: &GtkOrigin, key: &str) -> Option<GtkActivation> {
    let (action, target) = if key == "default" {
        match &origin.default_action {
            Some(action) => (action.clone(), origin.default_target.clone()),
            None => return Some(GtkActivation::OpenApp),
        }
    } else {
        let button = origin.button(key)?;
        (button.action.clone(), button.target.clone())
    };
    let target = target.as_deref().and_then(decode_target);
    Some(match action.strip_prefix("app.") {
        Some(name) => GtkActivation::AppAction {
            name: name.to_owned(),
            target,
        },
        None => GtkActivation::Invoked { action, target },
    })
}

/// A string as an owned variant.
fn owned_str(text: &str) -> OwnedVariant {
    Variant::from(text.to_owned())
        .try_to_owned()
        .expect("a string holds no file descriptor")
}

/// The platform data GNOME sends with an activation (`activation-token`,
/// and `desktop-startup-id` for older toolkits).
pub fn platform_data(token: Option<&str>, startup_id: bool) -> HashMap<String, OwnedVariant> {
    let mut data = HashMap::new();
    if let Some(token) = token.filter(|t| !t.is_empty()) {
        data.insert("activation-token".to_owned(), owned_str(token));
        if startup_id {
            data.insert("desktop-startup-id".to_owned(), owned_str(token));
        }
    }
    data
}

/// The `parameter` array of an activation. A typed `reply` comes last, as
/// the portal documents it: `[target, text]` for an `app.` action, and
/// `[target, platform data, text]` (`platform` given) for any other. An
/// absent target is left out.
fn parameter(
    target: Option<OwnedVariant>,
    platform: Option<&HashMap<String, OwnedVariant>>,
    reply: Option<&str>,
) -> Vec<OwnedVariant> {
    let mut parameter: Vec<OwnedVariant> = target.into_iter().collect();
    if let Some(text) = reply {
        parameter.extend(platform.map(|data| {
            Variant::from(data.clone())
                .try_to_owned()
                .expect("platform data holds no file descriptor")
        }));
        parameter.push(owned_str(text));
    }
    parameter
}

/// Called with the app id when an `app.` action falls back to opening
/// the app because its bus name has no owner and no D-Bus activation.
pub type AppOpener = Arc<dyn Fn(&str) + Send + Sync>;

/// Whether `error` means the target bus name has no owner and no
/// activation (`.service` file).
fn is_service_unknown(error: &zbus::Error) -> bool {
    match error {
        zbus::Error::FDO(fdo) => matches!(
            fdo.as_ref(),
            zbus::fdo::Error::ServiceUnknown(_) | zbus::fdo::Error::NameHasNoOwner(_)
        ),
        zbus::Error::MethodError(name, _, _) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
        ),
        _ => false,
    }
}

/// Carry out `activation` of `origin`'s notification on `conn`, with the
/// text typed for a `reply` button (never logged), off the caller's
/// thread: activating an app may D-Bus start it. Returns
/// whether the shell should open the app synchronously (`OpenApp`).
/// When `AppAction` fails with `ServiceUnknown` (name has no owner and
/// no activation), calls `open_app` with `origin.app_id` from the
/// worker thread instead of silently dropping the activation.
pub fn activate(
    conn: &zbus::Connection,
    origin: &GtkOrigin,
    activation: GtkActivation,
    reply: Option<&str>,
    token: Option<String>,
    open_app: Option<AppOpener>,
) -> bool {
    match activation {
        GtkActivation::OpenApp => true,
        GtkActivation::AppAction { name, target } => {
            let (conn, app_id) = (conn.clone(), origin.app_id.clone());
            let path = object_path(&app_id);
            let replied = reply.is_some();
            let params = parameter(target, None, reply);
            match std::thread::Builder::new()
                .name("tuna-notification-action".into())
                .spawn(move || {
                    let platform = platform_data(token.as_deref(), true);
                    if let Err(e) = zbus::block_on(conn.call_method(
                        Some(app_id.as_str()),
                        path.as_str(),
                        Some(APPLICATION_INTERFACE),
                        "ActivateAction",
                        &(name, params, platform),
                    )) {
                        if is_service_unknown(&e) {
                            eprintln!(
                                "tuna-shell-host: notification app action failed ({e}); opening {app_id}"
                            );
                            if let Some(open_app) = open_app {
                                open_app(&app_id);
                            }
                        } else if replied {
                            // The app's error may quote the typed text.
                            eprintln!("tuna-shell-host: the app refused a notification reply");
                        } else {
                            eprintln!("tuna-shell-host: notification app action failed: {e}");
                        }
                    }
                }) {
                Ok(_) => false,
                Err(e) => {
                    eprintln!("tuna-shell-host: notification app action spawn failed: {e}");
                    true
                }
            }
        }
        GtkActivation::Invoked { action, target } => {
            let platform = platform_data(token.as_deref(), false);
            let params = parameter(target, Some(&platform), reply);
            if let Err(e) = zbus::block_on(conn.emit_signal(
                None::<&str>,
                GTK_NOTIFICATIONS_PATH,
                GTK_NOTIFICATIONS_NAME,
                "ActionInvoked",
                &(
                    origin.app_id.clone(),
                    origin.id.clone(),
                    action,
                    params,
                    platform,
                ),
            )) {
                eprintln!("tuna-shell-host: notification signal ActionInvoked failed: {e}");
            }
            false
        }
    }
}

/// `org.gtk.Notifications` errors (gnome-shell's `NotificationErrors`).
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.gtk.Notifications.Error")]
pub enum GtkNotificationError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// No installed app has this id.
    InvalidApp(String),
}

/// The `org.gtk.Notifications` object, over the shared center.
pub(crate) struct GtkNotifications {
    pub(crate) center: Arc<Mutex<NotificationCenter>>,
    pub(crate) on_change: Option<OnChange>,
    pub(crate) deliver_in: Option<glib::MainContext>,
    pub(crate) lookup: AppLookup,
}

impl GtkNotifications {
    fn changed(&self) {
        if let Some(on_change) = &self.on_change {
            on_change();
        }
    }
}

#[zbus::interface(name = "org.gtk.Notifications")]
impl GtkNotifications {
    /// `AddNotificationAsync`: file under the app, replacing its earlier
    /// notification with the same id.
    async fn add_notification(
        &self,
        app_id: String,
        id: String,
        notification: HashMap<String, OwnedVariant>,
    ) -> Result<(), GtkNotificationError> {
        let (center, lookup) = (self.center.clone(), self.lookup.clone());
        let invalid = format!("The app by ID \"{app_id}\" could not be found");
        let file = move || -> bool {
            if !app_id_is_valid(&app_id) {
                return false;
            }
            let Some(app) = lookup(&app_id) else {
                return false;
            };
            if let Ok(mut center) = center.lock() {
                // Writes a `bytes` icon: under the lock, so no other notice
                // that leaves meanwhile takes the file away.
                let incoming = incoming(&app_id, &id, &app, &notification, center.icon_dir());
                let old = center.gtk_notification(&app_id, &id);
                center.supersede(old, incoming);
            }
            true
        };
        // Filing consults the policy store (GSettings) and the app
        // directories: on the owner's main context when it names one.
        let filed = match &self.deliver_in {
            Some(context) => context.spawn(async move { file() }).await.unwrap_or(false),
            None => file(),
        };
        if !filed {
            return Err(GtkNotificationError::InvalidApp(invalid));
        }
        self.changed();
        Ok(())
    }

    /// `RemoveNotificationAsync`: take the app's notification away.
    fn remove_notification(&self, app_id: String, id: String) {
        if let Ok(mut center) = self.center.lock() {
            if let Some(old) = center.gtk_notification(&app_id, &id) {
                center.remove(old);
            }
        }
        self.changed();
    }

    /// A non-`app.` action of an app's notification was activated.
    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        app_id: String,
        id: String,
        action: String,
        parameter: Vec<OwnedVariant>,
        platform_data: HashMap<String, OwnedVariant>,
    ) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict(pairs: Vec<(&str, Variant<'static>)>) -> HashMap<String, OwnedVariant> {
        pairs
            .into_iter()
            .map(|(k, v)| {
                (
                    k.to_owned(),
                    Variant::Variant(Box::new(v)).try_to_owned().expect("owned"),
                )
            })
            .collect()
    }

    fn st(fields: Vec<Variant<'static>>) -> Variant<'static> {
        let mut builder = zbus::wire::StructureBuilder::new();
        for field in fields {
            builder = builder.append_field(field);
        }
        Variant::Structure(builder.build().expect("structure"))
    }

    #[test]
    fn object_paths_follow_gapplication() {
        assert_eq!(object_path("org.gnome.Notes"), "/org/gnome/Notes");
        assert_eq!(object_path("com.example.my-app"), "/com/example/my_app");
        assert!(app_id_is_valid("com.example.App"));
        assert!(!app_id_is_valid("app"));
        assert!(!app_id_is_valid("com..App"));
        assert!(!app_id_is_valid("com.example.1App"));
    }

    #[test]
    fn priority_wins_over_urgent_as_in_gnome() {
        let p = |p: &str| urgency(&dict(vec![("priority", Variant::from(p.to_owned()))]));
        assert_eq!(p("low"), Urgency::Low);
        assert_eq!(p("normal"), Urgency::Normal);
        assert_eq!(p("high"), Urgency::High);
        assert_eq!(p("urgent"), Urgency::Critical);
        assert_eq!(p("bogus"), Urgency::Normal);
        let both = dict(vec![
            ("priority", Variant::from("low".to_owned())),
            ("urgent", Variant::Bool(true)),
        ]);
        assert_eq!(urgency(&both), Urgency::Low);
        assert_eq!(
            urgency(&dict(vec![("urgent", Variant::Bool(true))])),
            Urgency::Critical
        );
        assert_eq!(urgency(&HashMap::new()), Urgency::Normal);
    }

    #[test]
    fn serialized_icons_read_as_gicon_deserialize_does() {
        let names = Variant::from(vec!["mail-unread-symbolic".to_owned(), "mail".to_owned()]);
        let themed = st(vec![
            Variant::from("themed".to_owned()),
            Variant::Variant(Box::new(names)),
        ]);
        assert_eq!(icon_in(&themed, None), "mail-unread-symbolic");
        let file = st(vec![
            Variant::from("file".to_owned()),
            Variant::Variant(Box::new(Variant::from("file:///tmp/a.png".to_owned()))),
        ]);
        assert_eq!(icon_in(&file, None), "file:///tmp/a.png");
        assert_eq!(
            icon_in(&Variant::from("dialog-information".to_owned()), None),
            "dialog-information"
        );
        let dir = std::env::temp_dir().join(format!("tuna-gtk-icons-{}", std::process::id()));
        let png = vec![0x89u8, b'P', b'N', b'G', 1, 2, 3];
        let bytes = st(vec![
            Variant::from("bytes".to_owned()),
            Variant::Variant(Box::new(Variant::from(png.clone()))),
        ]);
        let path = icon_in(&bytes, Some(dir.clone()));
        assert!(path.starts_with(dir.to_str().unwrap()), "{path}");
        assert_eq!(std::fs::read(&path).unwrap(), png);
        assert_eq!(
            icon_in(&bytes, Some(dir.clone())),
            path,
            "same picture, same file"
        );
        let _ = std::fs::remove_dir_all(dir);
        let fd = st(vec![
            Variant::from("file-descriptor".to_owned()),
            Variant::Variant(Box::new(Variant::U32(0))),
        ]);
        assert_eq!(icon_in(&fd, None), "");
    }

    #[test]
    fn only_a_file_sound_plays() {
        let file = dict(vec![(
            "sound",
            st(vec![
                Variant::from("file".to_owned()),
                Variant::Variant(Box::new(Variant::from(
                    "/usr/share/sounds/a.oga".to_owned(),
                ))),
            ]),
        )]);
        assert_eq!(sound(&file).file, "/usr/share/sounds/a.oga");
        for word in ["default", "silent"] {
            assert!(sound(&dict(vec![("sound", Variant::from(word.to_owned()))])).is_empty());
        }
    }

    #[test]
    fn buttons_and_default_action_route_like_gnome() {
        let button = |label: &str, action: &str, target: Option<Variant<'static>>| {
            let mut b: HashMap<String, OwnedVariant> = HashMap::new();
            b.insert("label".into(), owned_str(label));
            b.insert("action".into(), owned_str(action));
            if let Some(t) = target {
                b.insert(
                    "target".into(),
                    Variant::Variant(Box::new(t)).try_to_owned().unwrap(),
                );
            }
            Variant::from(b)
        };
        let buttons = Variant::Array(zbus::wire::Array::from(vec![
            button(
                "Reply",
                "app.reply",
                Some(Variant::from("thread-7".to_owned())),
            ),
            button("Later", "snooze", None),
        ]));
        let n = dict(vec![
            ("title", Variant::from("New message".to_owned())),
            ("body", Variant::from("Hi".to_owned())),
            ("buttons", buttons),
            ("default-action", Variant::from("app.open".to_owned())),
            ("default-action-target", Variant::U32(42)),
        ]);
        let app = SourceApp {
            name: "Notes".into(),
            icon: Some("org.example.Notes".into()),
        };
        let incoming = incoming("org.example.Notes", "n1", &app, &n, None);
        assert_eq!(
            (incoming.title.as_str(), incoming.body.as_str()),
            ("New message", "Hi")
        );
        assert_eq!(incoming.desktop_entry, "org.example.Notes");
        assert_eq!(
            incoming
                .actions
                .iter()
                .map(|a| (a.id.as_str(), a.label.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("default", ""),
                ("button-0", "Reply"),
                ("button-1", "Later")
            ]
        );
        let origin = incoming.gtk.expect("gtk origin");
        assert_eq!(
            activation(&origin, "default"),
            Some(GtkActivation::AppAction {
                name: "open".into(),
                target: Some(OwnedVariant::from(42u32)),
            })
        );
        assert_eq!(
            activation(&origin, "button-0"),
            Some(GtkActivation::AppAction {
                name: "reply".into(),
                target: Some(owned_str("thread-7")),
            })
        );
        assert_eq!(
            activation(&origin, "button-1"),
            Some(GtkActivation::Invoked {
                action: "snooze".into(),
                target: None,
            })
        );
        assert_eq!(activation(&origin, "button-2"), None);
        let bare = GtkOrigin {
            app_id: "org.example.Notes".into(),
            id: "n2".into(),
            ..GtkOrigin::default()
        };
        assert_eq!(activation(&bare, "default"), Some(GtkActivation::OpenApp));
    }

    /// Only the `im.reply-with-text` purpose makes a reply button, which
    /// may leave out its label.
    #[test]
    fn a_reply_purpose_makes_a_reply_button() {
        let button = |fields: &[(&str, &str)]| {
            Variant::from(
                fields
                    .iter()
                    .map(|(key, text)| ((*key).to_owned(), owned_str(text)))
                    .collect::<HashMap<String, OwnedVariant>>(),
            )
        };
        let buttons = vec![
            button(&[
                ("label", "Answer"),
                ("action", "app.reply"),
                ("purpose", "im.reply-with-text"),
            ]),
            button(&[
                ("label", "Call"),
                ("action", "app.call"),
                ("purpose", "call.accept"),
            ]),
            button(&[("label", "Later"), ("action", "snooze")]),
            button(&[("action", "unlabelled"), ("purpose", "call.accept")]),
            button(&[("action", "reply"), ("purpose", "im.reply-with-text")]),
        ];
        let n = dict(vec![(
            "buttons",
            Variant::Array(zbus::wire::Array::from(buttons)),
        )]);
        let inc = incoming("org.example.Chat", "n1", &SourceApp::default(), &n, None);
        let origin = inc.gtk.expect("gtk origin");
        assert_eq!(
            origin
                .buttons
                .iter()
                .zip(&inc.actions[1..])
                .map(|(b, a)| (b.action.as_str(), a.label.as_str(), b.reply))
                .collect::<Vec<_>>(),
            [
                ("app.reply", "Answer", true),
                ("app.call", "Call", false),
                ("snooze", "Later", false),
                ("reply", "", true),
            ]
        );
        assert!(origin.takes_reply("button-0") && origin.takes_reply("button-3"));
        for key in [
            "button-1",
            "button-2",
            "button-4",
            "default",
            "inline-reply",
        ] {
            assert!(!origin.takes_reply(key), "{key}");
        }
    }

    #[test]
    fn incoming_bounds_buttons_actions_and_targets() {
        let button = |label: &str, action: &str, target: Option<Variant<'static>>| {
            let mut b: HashMap<String, OwnedVariant> = HashMap::new();
            b.insert("label".into(), owned_str(label));
            b.insert("action".into(), owned_str(action));
            if let Some(t) = target {
                b.insert(
                    "target".into(),
                    Variant::Variant(Box::new(t)).try_to_owned().unwrap(),
                );
            }
            Variant::from(b)
        };
        let huge = "t".repeat(crate::notifications::MAX_NAME_BYTES + 1);
        let mut rows = vec![button("Drop", &huge, Some(Variant::U32(1)))];
        for i in 0..crate::notifications::MAX_ACTIONS + 3 {
            rows.push(button(
                &format!("B{i}"),
                &format!("app.b{i}"),
                Some(Variant::from(huge.clone())),
            ));
        }
        let n = dict(vec![
            ("title", Variant::from("T".to_owned())),
            ("buttons", Variant::Array(zbus::wire::Array::from(rows))),
            ("default-action", Variant::from(huge.clone())),
            ("default-action-target", Variant::from(huge)),
        ]);
        let app = SourceApp {
            name: "Notes".into(),
            icon: None,
        };
        let inc = incoming("org.example.Notes", "n1", &app, &n, None);
        let origin = inc.gtk.expect("gtk origin");
        assert_eq!(origin.default_action, None);
        assert_eq!(origin.default_target, None);
        assert_eq!(origin.buttons.len(), crate::notifications::MAX_ACTIONS - 1);
        assert_eq!(origin.buttons[0].action, "app.b0");
        assert_eq!(origin.buttons[0].target, None);
    }

    /// An app updates its notification by sending the same id again, most
    /// often with the same picture: the file the update shows must stay.
    #[test]
    fn an_update_with_the_same_bytes_icon_keeps_its_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut center = NotificationCenter::new();
        center.icon_dir_override = Some(dir.path().to_owned());
        let daemon = GtkNotifications {
            center: Arc::new(Mutex::new(center)),
            on_change: None,
            deliver_in: None,
            lookup: Arc::new(|_: &str| {
                Some(SourceApp {
                    name: "Notes".into(),
                    icon: None,
                })
            }),
        };
        let add = |id: &str, picture: &[u8]| {
            let icon = st(vec![
                Variant::from("bytes".to_owned()),
                Variant::Variant(Box::new(Variant::from(picture.to_vec()))),
            ]);
            let n = dict(vec![
                ("title", Variant::from("T".to_owned())),
                ("icon", icon),
            ]);
            zbus::block_on(daemon.add_notification("org.example.Notes".into(), id.into(), n))
                .expect("filed");
            let center = daemon.center.lock().unwrap();
            let newest = center.history().back().unwrap();
            PathBuf::from(newest.image())
        };
        let files = || std::fs::read_dir(dir.path()).unwrap().count();

        let first = add("n1", b"one");
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        for round in 0..3 {
            assert_eq!(add("n1", b"one"), first);
            assert!(first.exists(), "update {round} lost the icon file");
        }
        assert_eq!(daemon.center.lock().unwrap().history().len(), 1);

        // An update with another picture drops the old file, unless another
        // notification still shows it.
        let second = add("n1", b"two");
        assert!(second.exists() && !first.exists());
        assert_eq!(add("n2", b"two"), second);
        let third = add("n1", b"three");
        assert!(second.exists() && third.exists());
        daemon.remove_notification("org.example.Notes".into(), "n2".into());
        daemon.remove_notification("org.example.Notes".into(), "n1".into());
        assert_eq!(files(), 0, "no notification, no icon file");
    }

    #[test]
    fn targets_survive_the_queue_file_encoding() {
        for target in [
            Variant::U32(7),
            Variant::from("x".to_owned()),
            Variant::from(vec![1i32, 2, 3]),
        ] {
            let bytes = encode_target(&target).expect("encodes");
            let back = decode_target(&bytes).expect("decodes");
            assert_eq!(Variant::from(back), target);
        }
    }

    #[test]
    fn service_unknown_errors_trigger_open_app_fallback() {
        assert!(is_service_unknown(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::ServiceUnknown("no owner".into())
        ))));
        assert!(is_service_unknown(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::NameHasNoOwner("no owner".into())
        ))));
        assert!(!is_service_unknown(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::UnknownMethod("no method".into())
        ))));
        assert!(!is_service_unknown(&zbus::Error::FDO(Box::new(
            zbus::fdo::Error::Failed("app failed".into())
        ))));
    }
}
