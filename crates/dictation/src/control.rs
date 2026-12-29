use crate::config::Config;
use crate::handoff::{plan, Plan};
use crate::wire::ENGINE_NAME;
use gio::glib;
use gio::prelude::*;
use std::time::Duration;

pub const SESSION_NAME: &str = "org.tuna.Dictation";
pub const SESSION_PATH: &str = "/org/tuna/Dictation";
pub const SESSION_IFACE: &str = "org.tuna.Dictation";
pub const SESSION_XML: &str = r#"<node>
  <interface name="org.tuna.Dictation">
    <method name="Toggle"><arg direction="in" type="s" name="restore_engine"/></method>
  </interface>
</node>"#;

pub const IBUS: &str = "org.freedesktop.IBus";
pub const IBUS_PATH: &str = "/org/freedesktop/IBus";
const CALL_TIMEOUT_MS: i32 = 5000;
const ENGINE_APPEARS: Duration = Duration::from_secs(3);
const ENGINE_POLL: Duration = Duration::from_millis(100);

fn call(
    bus: &gio::DBusConnection,
    name: &str,
    path: &str,
    interface: &str,
    method: &str,
    args: Option<&glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    bus.call_sync(
        Some(name),
        path,
        interface,
        method,
        args,
        None,
        gio::DBusCallFlags::NONE,
        CALL_TIMEOUT_MS,
        gio::Cancellable::NONE,
    )
}

fn ibus_property(bus: &gio::DBusConnection, name: &str) -> Option<glib::Variant> {
    let args = (IBUS, name).to_variant();
    call(
        bus,
        IBUS,
        IBUS_PATH,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(&args),
    )
    .ok()
    .map(|reply| reply.child_value(0))
}

fn global_engine(bus: &gio::DBusConnection) -> Option<String> {
    let desc = ibus_property(bus, "GlobalEngine")?;
    tuna_ibus::engines::parse_engine(&desc).map(|engine| engine.name)
}

fn field_focused(bus: &gio::DBusConnection) -> bool {
    let Some(context) = ibus_property(bus, "CurrentInputContext") else {
        return false;
    };
    let mut inner = context;
    while inner.is_type(glib::VariantTy::VARIANT) {
        match inner.as_variant() {
            Some(next) => inner = next,
            None => return false,
        }
    }
    inner.str().is_some_and(|path| path.len() > 1)
}

fn ask_engine_to_toggle(restore: &str) -> Result<(), String> {
    let session = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| e.to_string())?;
    let args = (restore,).to_variant();
    let mut waited = Duration::ZERO;
    loop {
        match call(
            &session,
            SESSION_NAME,
            SESSION_PATH,
            SESSION_IFACE,
            "Toggle",
            Some(&args),
        ) {
            Ok(_) => return Ok(()),
            Err(e) if waited >= ENGINE_APPEARS || !e.matches(gio::DBusError::ServiceUnknown) => {
                return Err(e.to_string())
            }
            Err(_) => {
                std::thread::sleep(ENGINE_POLL);
                waited += ENGINE_POLL;
            }
        }
    }
}

fn set_global_engine(
    bus: &gio::DBusConnection,
    engine: &str,
) -> Result<glib::Variant, glib::Error> {
    let args = (engine,).to_variant();
    call(bus, IBUS, IBUS_PATH, IBUS, "SetGlobalEngine", Some(&args))
}

/// `tuna-dictation-engine --toggle`: what the shells' dictation key runs.
pub fn run_toggle() -> Result<(), String> {
    if !Config::load().enabled {
        return Ok(());
    }
    let address = tuna_ibus::address().ok_or("no IBus bus (is ibus-daemon running?)")?;
    let bus = gio::DBusConnection::for_address_sync(
        &address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .map_err(|e| e.to_string())?;
    match plan(global_engine(&bus).as_deref(), field_focused(&bus)) {
        Plan::Nothing => Ok(()),
        Plan::Toggle => ask_engine_to_toggle(""),
        Plan::SwitchThenToggle { previous } => {
            set_global_engine(&bus, ENGINE_NAME)
                .map_err(|e| format!("could not switch to {ENGINE_NAME}: {e}"))?;
            ask_engine_to_toggle(&previous).inspect_err(|_| {
                let _ = set_global_engine(&bus, &previous);
            })
        }
    }
}

/// Make `engine` IBus's global engine again, on the engine's own connection.
pub fn restore_engine(bus: &gio::DBusConnection, engine: &str) {
    let args = (engine,).to_variant();
    bus.call(
        Some(IBUS),
        IBUS_PATH,
        IBUS,
        "SetGlobalEngine",
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        CALL_TIMEOUT_MS,
        gio::Cancellable::NONE,
        |reply| {
            if let Err(e) = reply {
                eprintln!("tuna-dictation-engine: could not restore the input source: {e}");
            }
        },
    );
}
