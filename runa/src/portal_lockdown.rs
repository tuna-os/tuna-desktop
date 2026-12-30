//! Portal lockdown: `org.gnome.desktop.privacy` as `org.freedesktop.impl.portal.Lockdown`, under
//! the Tuna backend's name. The GTK shell publishes it from
//! [`tuna_shell_host::lockdown`] over a connection of its own. Here it is on the connection that
//! the compositor names as the shell's, since that name also serves the portals' questions
//! (`access.rs`, ADR 0034).
//!
//! Anybody may read the switches. Only the portal frontend may set one: the connection owns names
//! that sandboxed apps are let talk to, and the bus then lets them call every object on it.
//!
//! The policy and the settings are the ones both shells share. A set is written at once; one that
//! the settings refuse is an error.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gio::prelude::*;
use tuna_shell_host::lockdown::{LOCKDOWN_IFACE, LOCKDOWN_NAME, LOCKDOWN_PATH};
use tuna_shell_host::settings::{
    DISABLE_CAMERA_KEY, DISABLE_MICROPHONE_KEY, DISABLE_SOUND_OUTPUT_KEY, PrivacyPolicy,
    SettingsBackend, refresh_privacy, write_disable_camera, write_disable_microphone,
    write_disable_sound_output,
};

use crate::access::FRONTEND;
use crate::bus_names::own_name;

const XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.Lockdown">
  <property name="disable-camera" type="b" access="readwrite"/>
  <property name="disable-microphone" type="b" access="readwrite"/>
  <property name="disable-sound-output" type="b" access="readwrite"/>
</interface></node>"#;

/// Each property, which is named like its key, and its value.
fn values(policy: &PrivacyPolicy) -> [(&'static str, bool); 3] {
    [
        (DISABLE_CAMERA_KEY, policy.camera_disabled),
        (DISABLE_MICROPHONE_KEY, policy.microphone_disabled),
        (DISABLE_SOUND_OUTPUT_KEY, policy.sound_output_disabled),
    ]
}

pub struct Lockdown {
    bus: gio::DBusConnection,
    backend: Rc<dyn SettingsBackend>,
    /// What the properties read.
    live: Cell<PrivacyPolicy>,
    /// Keeps the `changed` signal coming.
    watched: RefCell<Option<gio::Settings>>,
}

impl Lockdown {
    /// Reads the settings again and says what has moved.
    pub fn sync(&self) {
        let before = self.live.get();
        let mut now = before;
        refresh_privacy(&mut now, &*self.backend);
        if now == before {
            return;
        }
        self.live.set(now);
        let changed: HashMap<&str, glib::Variant> = values(&before)
            .into_iter()
            .zip(values(&now))
            .filter(|(before, now)| before != now)
            .map(|(_, (name, value))| (name, value.to_variant()))
            .collect();
        if let Err(e) = self.bus.emit_signal(
            None,
            LOCKDOWN_PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            Some(&(LOCKDOWN_IFACE, changed, Vec::<String>::new()).to_variant()),
        ) {
            eprintln!("runa-tuna: the portals' lockdown: {e}");
        }
    }

    fn set(&self, property: &str, value: bool) -> bool {
        let write = match property {
            DISABLE_CAMERA_KEY => write_disable_camera,
            DISABLE_MICROPHONE_KEY => write_disable_microphone,
            DISABLE_SOUND_OUTPUT_KEY => write_disable_sound_output,
            _ => return false,
        };
        let written = write(&*self.backend, value);
        self.sync();
        written
    }

    /// Follows the changes that others make to `settings`.
    pub fn follow(self: &Rc<Self>, settings: gio::Settings) {
        let weak = Rc::downgrade(self);
        settings.connect_changed(None, move |_, _| {
            if let Some(me) = weak.upgrade() {
                me.sync();
            }
        });
        // GSettings reports a key only after it was read with a handler connected.
        if let Some(schema) = settings.settings_schema() {
            for (key, _) in values(&PrivacyPolicy::default()) {
                if schema.has_key(key) {
                    let _ = settings.value(key);
                }
            }
        }
        self.watched.replace(Some(settings));
        // What changed before the handler was there.
        self.sync();
    }
}

/// Whether `sender` is the portal frontend: whatever owns its name now. A sandboxed app can't.
fn is_frontend(bus: &gio::DBusConnection, sender: Option<&str>) -> bool {
    let owner = bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetNameOwner",
        Some(&(FRONTEND,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    );
    let owner = owner.ok().and_then(|reply| reply.get::<(String,)>());
    owner.is_some_and(|(owner,)| sender == Some(owner.as_str()))
}

/// Exports the object on `bus`, then takes the Tuna backend's name, or waits for its owner to
/// free it. Whatever else the name serves has to be exported before this is called.
pub fn serve(
    bus: &gio::DBusConnection,
    backend: Rc<dyn SettingsBackend>,
) -> Result<Rc<Lockdown>, glib::Error> {
    let lockdown = Rc::new(Lockdown {
        bus: bus.clone(),
        backend,
        live: Cell::default(),
        watched: RefCell::default(),
    });
    // Before anybody can ask: a camera that was switched off before login never reads as on.
    let mut live = PrivacyPolicy::default();
    refresh_privacy(&mut live, &*lockdown.backend);
    lockdown.live.set(live);
    let interface = gio::DBusNodeInfo::for_xml(XML)?
        .lookup_interface(LOCKDOWN_IFACE)
        .ok_or_else(|| glib::Error::new(gio::IOErrorEnum::Failed, "no Lockdown interface"))?;
    let (read, write) = (lockdown.clone(), lockdown.clone());
    bus.register_object(LOCKDOWN_PATH, &interface)
        .property(move |_, _, _, _, property| {
            let value = values(&read.live.get())
                .into_iter()
                .find(|(name, _)| *name == property);
            value.is_some_and(|(_, value)| value).to_variant()
        })
        .set_property(move |bus, sender, _, _, property, value| {
            is_frontend(&bus, sender)
                && value
                    .get::<bool>()
                    .is_some_and(|value| write.set(property, value))
        })
        .build()?;
    own_name(
        bus,
        LOCKDOWN_NAME,
        gio::BusNameOwnerFlags::NONE,
        || {},
        || eprintln!("runa-tuna: {LOCKDOWN_NAME} is another's; waiting for it"),
    );
    Ok(lockdown)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    use tuna_shell_host::settings::{MapBackend, PRIVACY_SCHEMA};

    use super::*;
    use crate::programs::test_bus::Bus;

    const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

    fn connect(address: &str) -> gio::DBusConnection {
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
        gio::DBusConnection::for_address_sync(address, flags, None, gio::Cancellable::NONE).unwrap()
    }

    type Reply = Result<glib::Variant, glib::Error>;

    /// Calls while the server answers on this same thread.
    fn call(
        context: &glib::MainContext,
        client: &gio::DBusConnection,
        to: &str,
        path: &str,
        method: (&str, &str),
        args: glib::Variant,
    ) -> Reply {
        let answer: Rc<RefCell<Option<Reply>>> = Rc::default();
        let into = answer.clone();
        client.call(
            Some(to),
            path,
            method.0,
            method.1,
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
            move |reply| *into.borrow_mut() = Some(reply),
        );
        turn(context, || answer.borrow().is_some());
        answer.take().unwrap()
    }

    fn turn(context: &glib::MainContext, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < end, "it never happened");
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn get(context: &glib::MainContext, client: &gio::DBusConnection, property: &str) -> Reply {
        let args = (LOCKDOWN_IFACE, property).to_variant();
        let method = (PROPERTIES, "Get");
        call(context, client, LOCKDOWN_NAME, LOCKDOWN_PATH, method, args)
    }

    fn switch(context: &glib::MainContext, client: &gio::DBusConnection, property: &str) -> bool {
        let reply = get(context, client, property).unwrap();
        reply.child_value(0).as_variant().unwrap().get().unwrap()
    }

    /// A call to the bus itself.
    fn dbus(
        context: &glib::MainContext,
        client: &gio::DBusConnection,
        method: &str,
        args: glib::Variant,
    ) -> Reply {
        let bus = "org.freedesktop.DBus";
        let path = "/org/freedesktop/DBus";
        call(context, client, bus, path, (bus, method), args)
    }

    fn own(context: &glib::MainContext, client: &gio::DBusConnection, name: &str) {
        dbus(context, client, "RequestName", (name, 4u32).to_variant()).unwrap();
    }

    fn owner(context: &glib::MainContext, client: &gio::DBusConnection) -> Option<String> {
        let args = (LOCKDOWN_NAME,).to_variant();
        let reply = dbus(context, client, "GetNameOwner", args);
        reply.ok()?.get::<(String,)>().map(|(owner,)| owner)
    }

    /// The test has a bus, a context and a client of its own, and a server to serve on.
    fn with_bus(test: impl FnOnce(&glib::MainContext, &str, gio::DBusConnection)) {
        let _one = crate::test_dispatch_guard();
        let bus = Bus::new();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                test(&context, &bus.1, connect(&bus.1));
                while context.iteration(false) {}
            })
            .unwrap();
    }

    #[test]
    fn the_switches_are_read_before_the_name_is_taken_set_and_followed() {
        with_bus(|context, address, server| {
            let client = connect(address);
            let changes: Rc<RefCell<Vec<(String, bool)>>> = Rc::default();
            let into = changes.clone();
            let _heard = client.subscribe_to_signal(
                None,
                Some(PROPERTIES),
                Some("PropertiesChanged"),
                Some(LOCKDOWN_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let changed = signal.parameters.child_value(1);
                    for (name, value) in changed.get::<HashMap<String, glib::Variant>>().unwrap() {
                        into.borrow_mut().push((name, value.get().unwrap()));
                    }
                },
            );
            let backend = Rc::new(MapBackend::with_values(&[(
                PRIVACY_SCHEMA,
                DISABLE_CAMERA_KEY,
                "true",
            )]));
            let lockdown = serve(&server, backend.clone()).unwrap();
            own(context, &client, FRONTEND);
            turn(context, || owner(context, &client).is_some());
            assert_eq!(
                owner(context, &client),
                server.unique_name().map(Into::into)
            );
            // Switched off before the start.
            assert!(switch(context, &client, DISABLE_CAMERA_KEY));
            assert!(!switch(context, &client, DISABLE_MICROPHONE_KEY));
            assert!(!switch(context, &client, DISABLE_SOUND_OUTPUT_KEY));

            for key in [DISABLE_MICROPHONE_KEY, DISABLE_SOUND_OUTPUT_KEY] {
                let args = (LOCKDOWN_IFACE, key, true.to_variant()).to_variant();
                let method = (PROPERTIES, "Set");
                call(context, &client, LOCKDOWN_NAME, LOCKDOWN_PATH, method, args).unwrap();
                assert_eq!(backend.boolean(PRIVACY_SCHEMA, key), Some(true));
                assert!(switch(context, &client, key));
            }
            backend.set_boolean(PRIVACY_SCHEMA, DISABLE_CAMERA_KEY, false);
            lockdown.sync();
            turn(context, || changes.borrow().len() == 3);
            assert!(!switch(context, &client, DISABLE_CAMERA_KEY));
            let changed = |key: &str, value| (key.to_owned(), value);
            assert_eq!(
                *changes.borrow(),
                [
                    changed(DISABLE_MICROPHONE_KEY, true),
                    changed(DISABLE_SOUND_OUTPUT_KEY, true),
                    changed(DISABLE_CAMERA_KEY, false),
                ]
            );
        });
    }

    #[test]
    fn a_set_that_the_settings_refuse_is_an_error_and_changes_nothing() {
        struct Locked;
        impl SettingsBackend for Locked {
            fn string(&self, _: &str, _: &str) -> Option<String> {
                None
            }
            fn set_string(&self, _: &str, _: &str, _: &str) -> bool {
                false
            }
        }
        with_bus(|context, address, server| {
            let client = connect(address);
            let _lockdown = serve(&server, Rc::new(Locked)).unwrap();
            own(context, &client, FRONTEND);
            turn(context, || owner(context, &client).is_some());
            let args = (LOCKDOWN_IFACE, DISABLE_CAMERA_KEY, true.to_variant()).to_variant();
            let method = (PROPERTIES, "Set");
            let set = call(context, &client, LOCKDOWN_NAME, LOCKDOWN_PATH, method, args);
            assert!(set.is_err());
            assert!(!switch(context, &client, DISABLE_CAMERA_KEY));
        });
    }

    #[test]
    fn only_the_portal_frontend_may_set_a_switch() {
        with_bus(|context, address, server| {
            let backend = Rc::new(MapBackend::with_values(&[(
                PRIVACY_SCHEMA,
                DISABLE_CAMERA_KEY,
                "true",
            )]));
            let _lockdown = serve(&server, backend.clone()).unwrap();
            // A name of the same connection that sandboxed apps are let talk to: the bus lets
            // them call every object behind it.
            let apps = "org.gnome.ScreenSaver";
            own(context, &server, apps);
            let [stranger, accounts] = [(); 2].map(|()| connect(address));
            own(context, &accounts, "org.tunaos.portal.Accounts");
            turn(context, || owner(context, &stranger).is_some());
            let set = |client: &gio::DBusConnection, to: &str| {
                let off = false.to_variant();
                let args = (LOCKDOWN_IFACE, DISABLE_CAMERA_KEY, off).to_variant();
                call(
                    context,
                    client,
                    to,
                    LOCKDOWN_PATH,
                    (PROPERTIES, "Set"),
                    args,
                )
            };
            for client in [&stranger, &accounts] {
                for to in [apps, LOCKDOWN_NAME] {
                    assert!(set(client, to).is_err(), "{to}");
                }
            }
            assert_eq!(
                backend.boolean(PRIVACY_SCHEMA, DISABLE_CAMERA_KEY),
                Some(true)
            );
            assert!(switch(context, &stranger, DISABLE_CAMERA_KEY));
            // The frontend may, until it gives its name up.
            own(context, &stranger, FRONTEND);
            set(&stranger, apps).unwrap();
            assert!(!switch(context, &stranger, DISABLE_CAMERA_KEY));
            backend.set_boolean(PRIVACY_SCHEMA, DISABLE_CAMERA_KEY, true);
            dbus(context, &stranger, "ReleaseName", (FRONTEND,).to_variant()).unwrap();
            assert!(set(&stranger, apps).is_err());
            assert_eq!(
                backend.boolean(PRIVACY_SCHEMA, DISABLE_CAMERA_KEY),
                Some(true)
            );
        });
    }

    #[test]
    fn a_name_that_is_anothers_is_taken_once_it_is_free() {
        with_bus(|context, address, server| {
            let other = connect(address);
            own(context, &other, LOCKDOWN_NAME);
            let _lockdown = serve(&server, Rc::new(MapBackend::default())).unwrap();
            let theirs = other.unique_name().map(String::from);
            assert_eq!(owner(context, &other), theirs);
            let release = (LOCKDOWN_NAME,).to_variant();
            dbus(context, &other, "ReleaseName", release).unwrap();
            let ours = server.unique_name().map(String::from);
            turn(context, || owner(context, &other) == ours);
        });
    }
}
