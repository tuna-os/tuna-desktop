//! Following who owns a name on a bus.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gio::prelude::*;

/// Bound on the question (ms).
const CALL_TIMEOUT_MS: i32 = 2000;

/// Call `f(true)` when `name` gains an owner and `f(false)` when it
/// loses one, starting with the current state.
pub fn watch_name(conn: &gio::DBusConnection, name: &str, f: impl Fn(bool) + 'static) {
    let f = Rc::new(f);
    let sub = {
        let f = f.clone();
        conn.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(name),
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let new_owner = signal.parameters.try_child_value(2);
                f(new_owner
                    .as_ref()
                    .and_then(|v| v.str())
                    .is_some_and(|s| !s.is_empty()));
            },
        )
    };
    std::mem::forget(sub);
    conn.call(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(name,).to_variant()),
        Some(glib::VariantTy::new("(b)").expect("valid type")),
        gio::DBusCallFlags::NONE,
        CALL_TIMEOUT_MS,
        None::<&gio::Cancellable>,
        move |reply| {
            let owned = reply
                .ok()
                .and_then(|v| v.child_value(0).get::<bool>())
                .unwrap_or(false);
            f(owned);
        },
    );
}

/// A connection to the session bus that nothing else in this program uses. The bus lets a sandboxed
/// app call every object behind a name it may talk to, whichever name the object is for, so what
/// asks for passwords stays away from the names that apps are given.
pub fn private_session_bus() -> Result<gio::DBusConnection, glib::Error> {
    let none = gio::Cancellable::NONE;
    let address = gio::dbus_address_get_for_bus_sync(gio::BusType::Session, none)?;
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
        | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    gio::DBusConnection::for_address_sync(&address, flags, None, none)
}

/// `g_bus_own_name_on_connection`, which gives the name up before the connection closes: GLib then
/// calls the lost handler with a NULL connection, which gio unwraps.
pub fn own_name(
    conn: &gio::DBusConnection,
    name: &str,
    flags: gio::BusNameOwnerFlags,
    acquired: impl Fn() + 'static,
    lost: impl Fn() + 'static,
) {
    let owner = Arc::new(Mutex::new(None));
    let closing = owner.clone();
    conn.connect_closed(move |_, _, _| {
        if let Some(id) = closing.lock().ok().and_then(|mut id| id.take()) {
            gio::bus_unown_name(id);
        }
    });
    let id = gio::bus_own_name_on_connection(
        conn,
        name,
        flags,
        move |_, _| acquired(),
        move |_, _| lost(),
    );
    if let Ok(mut owner) = owner.lock() {
        *owner = Some(id);
    };
}

/// Where [`bus_watch_name`] watches: a bus GLib connects to, or a
/// connection the caller made.
pub enum WatchBus<'a> {
    Type(gio::BusType),
    Connection(&'a gio::DBusConnection),
}

/// A `g_bus_watch_name` watch. Dropping it keeps watching; only
/// [`NameWatch::unwatch`] stops.
pub struct NameWatch(u32);

impl NameWatch {
    pub fn unwatch(self) {
        unsafe { gio::ffi::g_bus_unwatch_name(self.0) }
    }
}

/// `g_bus_watch_name`: `appeared` when `name` gains an owner, `vanished`
/// when it has none. GLib calls the vanished handler with a NULL
/// connection once the bus connection closes (session end) or could not
/// be made, which `gio::bus_watch_name` unwraps and panics on; these
/// handlers take no connection.
pub fn bus_watch_name(
    bus: WatchBus,
    name: &str,
    flags: gio::BusNameWatcherFlags,
    appeared: impl Fn() + 'static,
    vanished: impl Fn() + 'static,
) -> NameWatch {
    use glib::translate::{IntoGlib, ToGlibPtr};
    let appeared = glib::Closure::new_local(move |_| {
        appeared();
        None
    });
    let vanished = glib::Closure::new_local(move |_| {
        vanished();
        None
    });
    let id = unsafe {
        match bus {
            WatchBus::Type(bus_type) => gio::ffi::g_bus_watch_name_with_closures(
                bus_type.into_glib(),
                name.to_glib_none().0,
                flags.into_glib(),
                appeared.to_glib_none().0,
                vanished.to_glib_none().0,
            ),
            WatchBus::Connection(connection) => {
                gio::ffi::g_bus_watch_name_on_connection_with_closures(
                    connection.to_glib_none().0,
                    name.to_glib_none().0,
                    flags.into_glib(),
                    appeared.to_glib_none().0,
                    vanished.to_glib_none().0,
                )
            }
        }
    };
    NameWatch(id)
}
