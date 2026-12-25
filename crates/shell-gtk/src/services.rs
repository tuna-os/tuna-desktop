//! Quick-settings services (#55): the daemons behind GNOME 51's grid.
//!
//! Every caller is asynchronous on the GLib main loop and bounded by a
//! call timeout, so an absent or stuck daemon can never hang the shell.
//! A tile whose daemon is not on the bus is hidden, as GNOME hides it.
//!
//! - Wi-Fi and Wired: NetworkManager (system bus).
//! - Bluetooth: BlueZ's first adapter (system bus).
//! - Power Mode: power-profiles-daemon, under its UPower name or the
//!   older `net.hadess` one (system bus).
//! - Brightness: the first sysfs backlight, written through logind's
//!   `SetBrightness` so the shell needs no root.
//! - Volume: `wpctl` against the default PipeWire sink.
//!
//! Night Light and Dark Style are plain GSettings keys and live with
//! the grid in `main.rs`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::prelude::*;

use crate::logic;

/// Bound on every D-Bus round trip (ms).
const CALL_TIMEOUT_MS: i32 = 2000;
const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

const NM_NAME: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
/// NetworkManager device types.
const NM_DEVICE_ETHERNET: u32 = 1;
const NM_DEVICE_WIFI: u32 = 2;
/// NM_ACTIVE_CONNECTION_STATE / NM_DEVICE_STATE_ACTIVATED.
const NM_DEVICE_ACTIVATED: u32 = 100;

const BLUEZ_NAME: &str = "org.bluez";
const BLUEZ_ADAPTER_IFACE: &str = "org.bluez.Adapter1";

/// power-profiles-daemon names, newest first.
const PPD: [(&str, &str, &str); 2] = [
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
        "org.freedesktop.UPower.PowerProfiles",
    ),
    (
        "net.hadess.PowerProfiles",
        "/net/hadess/PowerProfiles",
        "net.hadess.PowerProfiles",
    ),
];

const LOGIND_NAME: &str = "org.freedesktop.login1";
const LOGIND_SESSION_PATH: &str = "/org/freedesktop/login1/session/auto";
const LOGIND_SESSION_IFACE: &str = "org.freedesktop.login1.Session";

/// One quick-settings toggle: the button plus its subtitle line.
#[derive(Clone)]
pub struct Tile {
    pub button: gtk::ToggleButton,
    pub subtitle: gtk::Label,
    /// The toggle's icon (GNOME swaps it with state, e.g. power profile).
    pub icon: gtk::Image,
    /// What the grid places and hides: the button, or the button with
    /// its menu arrow.
    pub outer: gtk::Widget,
    /// Set while the shell itself updates the button from daemon
    /// state, so the toggled handler does not echo it back.
    syncing: Rc<Cell<bool>>,
}

impl Tile {
    pub fn new(button: gtk::ToggleButton, subtitle: gtk::Label, icon: gtk::Image) -> Self {
        Self {
            outer: button.clone().upcast(),
            button,
            subtitle,
            icon,
            syncing: Rc::new(Cell::new(false)),
        }
    }

    /// Reflect daemon state without firing the user handler.
    pub fn show_state(&self, active: bool, subtitle: Option<&str>) {
        self.syncing.set(true);
        self.button.set_active(active);
        self.syncing.set(false);
        match subtitle {
            Some(text) => {
                self.subtitle.set_text(text);
                self.subtitle.set_visible(true);
            }
            None => self.subtitle.set_visible(false),
        }
    }

    /// Hide or show the whole tile; the grid closes the gap.
    pub fn present(&self, present: bool) {
        self.outer.set_visible(present);
    }

    /// Run `f` on user toggles only.
    pub fn on_user_toggle(&self, f: impl Fn(bool) + 'static) {
        let syncing = self.syncing.clone();
        self.button.connect_toggled(move |b| {
            if !syncing.get() {
                f(b.is_active());
            }
        });
    }
}

/// An object on a bus, reached by asynchronous calls only.
#[derive(Clone)]
struct Remote {
    conn: gio::DBusConnection,
    name: String,
    path: String,
    iface: String,
}

impl Remote {
    fn new(conn: &gio::DBusConnection, name: &str, path: &str, iface: &str) -> Self {
        Self {
            conn: conn.clone(),
            name: name.to_owned(),
            path: path.to_owned(),
            iface: iface.to_owned(),
        }
    }

    /// Call a method. With `reply`, GDBus checks the reply's type, so a
    /// misbehaving daemon reads as no answer instead of a crash.
    fn call(
        &self,
        iface: &str,
        method: &str,
        args: Option<glib::Variant>,
        reply: Option<&str>,
        done: impl FnOnce(Option<glib::Variant>) + 'static,
    ) {
        let reply = reply.and_then(|r| glib::VariantTy::new(r).ok());
        self.conn.call(
            Some(&self.name),
            &self.path,
            iface,
            method,
            args.as_ref(),
            reply,
            gio::DBusCallFlags::NO_AUTO_START,
            CALL_TIMEOUT_MS,
            None::<&gio::Cancellable>,
            move |reply| done(reply.ok()),
        );
    }

    /// Every property as an `a{sv}` dict.
    fn get_all(&self, done: impl FnOnce(Option<glib::VariantDict>) + 'static) {
        let args = (self.iface.as_str(),).to_variant();
        self.call(
            PROPS_IFACE,
            "GetAll",
            Some(args),
            Some("(a{sv})"),
            move |reply| done(reply.map(|v| glib::VariantDict::new(Some(&v.child_value(0))))),
        );
    }

    fn set(&self, prop: &str, value: glib::Variant) {
        // A Variant tuple member already serializes as `v`.
        let args = (self.iface.as_str(), prop, value).to_variant();
        self.call(PROPS_IFACE, "Set", Some(args), None, |_| {});
    }

    /// Re-read every property whenever the object announces a change.
    fn watch(&self, changed: impl Fn() + 'static) {
        let iface = self.iface.clone();
        let sub = self.conn.subscribe_to_signal(
            Some(&self.name),
            Some(PROPS_IFACE),
            Some("PropertiesChanged"),
            Some(&self.path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let source = signal.parameters.try_child_value(0);
                if source.as_ref().and_then(|v| v.str()) == Some(iface.as_str()) {
                    changed();
                }
            },
        );
        // The subscription lives as long as the shell.
        std::mem::forget(sub);
    }
}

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

fn dict_bool(d: &glib::VariantDict, key: &str) -> Option<bool> {
    d.lookup_value(key, None).and_then(|v| v.get::<bool>())
}

fn dict_string(d: &glib::VariantDict, key: &str) -> Option<String> {
    d.lookup_value(key, None).and_then(|v| v.get::<String>())
}

type OnPowerSaver = Rc<dyn Fn(bool)>;

/// Whether the power profile is power-saver, for what saves power with it
/// (blur.rs): [`power_profiles`] sets it, one listener follows it.
#[derive(Default)]
pub struct PowerSaver {
    on: Cell<bool>,
    listener: RefCell<Option<OnPowerSaver>>,
}

impl PowerSaver {
    /// Call `f` with the current value, then with each change.
    pub fn follow(&self, f: impl Fn(bool) + 'static) {
        let f: OnPowerSaver = Rc::new(f);
        *self.listener.borrow_mut() = Some(f.clone());
        f(self.on.get());
    }

    /// The daemon's active profile, or `None` when the daemon is gone.
    fn set_profile(&self, active: Option<&str>) {
        let on = active == Some("power-saver");
        if self.on.replace(on) != on {
            let listener = self.listener.borrow().clone();
            if let Some(f) = listener {
                f(on);
            }
        }
    }
}

/// The tiles and sliders this module drives.
pub struct Widgets {
    pub wifi: Tile,
    /// The Wi-Fi tile's network menu.
    pub wifi_menu: Rc<crate::wifi::WifiMenu>,
    /// The wired tile's profile menu; it drives the tile too.
    pub wired_menu: Rc<crate::wired::WiredMenu>,
    /// The Bluetooth tile's device menu.
    pub bt_menu: Rc<crate::bt_menu::BtMenu>,
    pub wired: Tile,
    pub bluetooth: Tile,
    /// The mobile-broadband tile and its modem menu.
    pub wwan: Tile,
    pub wwan_menu: Rc<crate::wwan::WwanMenu>,
    /// The location agent: the GeoClue2 agent behind the panel's
    /// in-use indicator (the switch lives in Settings).
    pub location_agent: Rc<crate::location::LocationAgent>,
    pub power_mode: Tile,
    pub power_saver: Rc<PowerSaver>,
    /// The Power Mode menu: its header icon and one item per profile
    /// (profile name, button, check ornament).
    pub power_header: gtk::Image,
    pub power_items: Vec<(&'static str, gtk::Button, gtk::Image)>,
    /// Panel status icons GNOME shows only while they mean something
    /// (panel.js `_indicators`): network, volume, power profile.
    pub panel_network: gtk::Image,
    pub panel_volume: gtk::Image,
    pub panel_power_profile: gtk::Image,
    pub panel_battery: gtk::Box,
    pub battery_icon: gtk::Image,
    /// The battery gauges (ahead of GNOME, #1724): the panel's and the pill's.
    pub battery_gauge: Rc<crate::battery_gauge::Gauge>,
    pub power_item_gauge: Rc<crate::battery_gauge::Gauge>,
    pub battery_percentage: gtk::Label,
    /// The panel's power icon, shown only without a battery.
    pub panel_shutdown: gtk::Image,
    /// Quick settings' battery pill (GNOME's `.power-item`).
    pub power_item: gtk::Button,
    pub power_item_icon: gtk::Image,
    pub power_item_label: gtk::Label,
    /// The microphone: the panel's privacy indicator and the slider row.
    pub panel_mic: gtk::Image,
    /// The panel's camera-in-use privacy indicator.
    pub panel_camera: gtk::Image,
    pub mic: gtk::Scale,
    pub mic_mute: gtk::Button,
    pub mic_row: gtk::Box,
    pub volume: gtk::Scale,
    pub mute: gtk::Button,
    pub brightness_row: gtk::Box,
    /// The sound output menu's rows and the slider's arrow opening it.
    pub sound_list: gtk::Box,
    pub sound_arrow: gtk::ToggleButton,
    /// The microphone slider's input menu rows and the arrow opening it.
    pub input_list: gtk::Box,
    pub input_arrow: gtk::ToggleButton,
    pub brightness: gtk::Scale,
    pub brightness_controller: Rc<crate::brightness_service::Controller>,
}

/// Wire every service to its widgets. Missing buses leave the tiles
/// hidden; nothing here blocks.
pub fn attach(w: &Rc<Widgets>) {
    for tile in [&w.wifi, &w.wired, &w.bluetooth, &w.wwan, &w.power_mode] {
        tile.present(false);
    }
    let w2 = w.clone();
    connect_system_bus(
        &w.brightness_row,
        &w.brightness,
        &w.brightness_controller,
        move |conn| {
            network(conn, &w2);
            bluetooth(conn, &w2);
            location(conn, &w2);
            power_profiles(conn, &w2, 0);
            battery(conn, &w2);
        },
    );
    audio(w);
}

/// Connect to the system bus, asynchronously, and hand the connection to
/// `services`; without a bus `services` never runs. The brightness row
/// stays hidden until the attempt ends, then follows the backlight either
/// way: its level is read from sysfs, not from the bus.
fn connect_system_bus(
    row: &gtk::Box,
    scale: &gtk::Scale,
    controller: &Rc<crate::brightness_service::Controller>,
    services: impl FnOnce(&gio::DBusConnection) + 'static,
) {
    row.set_visible(false);
    let (row, scale, controller) = (row.clone(), scale.clone(), controller.clone());
    gio::bus_get(
        gio::BusType::System,
        None::<&gio::Cancellable>,
        move |conn| {
            brightness(conn.as_ref().ok(), &row, &scale, &controller);
            match conn {
                Ok(conn) => services(&conn),
                Err(e) => eprintln!("tuna-shell-gtk: no system bus, service tiles hidden: {e}"),
            }
        },
    );
}

fn network(conn: &gio::DBusConnection, w: &Rc<Widgets>) {
    w.wifi_menu.set_panel(w.panel_network.clone());
    let nm = Remote::new(conn, NM_NAME, NM_PATH, NM_NAME);
    let refresh: Rc<dyn Fn()> = {
        let (nm, w) = (nm.clone(), w.clone());
        let conn = conn.clone();
        Rc::new(move || {
            let w1 = w.clone();
            nm.get_all(move |props| {
                let Some(props) = props else {
                    w1.wifi.present(false);
                    return;
                };
                let on = dict_bool(&props, "WirelessEnabled").unwrap_or(false);
                // GNOME's subtitle is the connected network's name.
                w1.wifi_menu.set_enabled(on);
                // The WWAN tile shows the master modem switch.
                w1.wwan_menu
                    .set_enabled(dict_bool(&props, "WwanEnabled").unwrap_or(false));
            });
            // Which tiles exist depends on the devices present.
            let (w, conn) = (w.clone(), conn.clone());
            nm.call(NM_NAME, "GetDevices", None, Some("(ao)"), move |reply| {
                let paths: Vec<String> = reply
                    .and_then(|v| v.child_value(0).get::<Vec<glib::variant::ObjectPath>>())
                    .map(|p| p.into_iter().map(|p| p.as_str().to_owned()).collect())
                    .unwrap_or_default();
                let seen = Rc::new(RefCell::new((false, false, false)));
                let wifi_device: Rc<RefCell<Option<String>>> = Rc::default();
                let left = Rc::new(Cell::new(paths.len()));
                if paths.is_empty() {
                    w.wifi.present(false);
                }
                for path in paths {
                    let dev = Remote::new(&conn, NM_NAME, &path, NM_DEVICE_IFACE);
                    let (w, seen, left) = (w.clone(), seen.clone(), left.clone());
                    let (wifi_device, conn, path) =
                        (wifi_device.clone(), conn.clone(), path.clone());
                    dev.get_all(move |props| {
                        if let Some(props) = props {
                            let kind = props
                                .lookup_value("DeviceType", None)
                                .and_then(|v| v.get::<u32>());
                            let state = props
                                .lookup_value("State", None)
                                .and_then(|v| v.get::<u32>())
                                .unwrap_or(0);
                            let mut s = seen.borrow_mut();
                            match kind {
                                Some(NM_DEVICE_WIFI) => {
                                    s.0 = true;
                                    wifi_device.borrow_mut().get_or_insert(path);
                                }
                                Some(NM_DEVICE_ETHERNET) => {
                                    s.1 = true;
                                    s.2 |= state == NM_DEVICE_ACTIVATED;
                                }
                                _ => {}
                            }
                        }
                        left.set(left.get() - 1);
                        if left.get() == 0 {
                            let (wifi, wired, connected) = *seen.borrow();
                            w.wifi.present(wifi);
                            w.wifi_menu.attach(&conn, wifi_device.borrow().clone());
                            w.wired_menu.attach(&conn);
                            w.wwan_menu.attach(&conn);
                            // GNOME's primary network indicator: shown
                            // while the main connection is up.
                            w.wifi_menu.set_wired_up(wired && connected);
                        }
                    });
                }
            });
        })
    };
    {
        let refresh = refresh.clone();
        nm.watch(move || refresh());
    }
    {
        let w = w.clone();
        watch_name(conn, NM_NAME, move |owned| {
            if owned {
                refresh();
            } else {
                w.wifi.present(false);
                w.wired_menu.detach();
                w.wwan_menu.detach();
                w.wifi_menu.set_wired_up(false);
                w.panel_network.set_visible(false);
            }
        });
    }
    {
        let nm = nm.clone();
        w.wifi
            .on_user_toggle(move |on| nm.set("WirelessEnabled", on.to_variant()));
    }
}

/// Location services: export the GeoClue2 agent on the system bus and
/// follow its `InUse`. Settings owns the GSettings-backed master switch,
/// which continues to gate the agent even with GeoClue absent.
fn location(conn: &gio::DBusConnection, w: &Rc<Widgets>) {
    w.location_agent.attach(conn);
}

fn bluetooth(conn: &gio::DBusConnection, w: &Rc<Widgets>) {
    let adapter: Rc<RefCell<Option<Remote>>> = Rc::new(RefCell::new(None));
    let refresh: Rc<dyn Fn()> = {
        let (conn, w, adapter) = (conn.clone(), w.clone(), adapter.clone());
        Rc::new(move || {
            let manager = Remote::new(&conn, BLUEZ_NAME, "/", "org.freedesktop.DBus.ObjectManager");
            let (conn, w, adapter) = (conn.clone(), w.clone(), adapter.clone());
            manager.call(
                "org.freedesktop.DBus.ObjectManager",
                "GetManagedObjects",
                None,
                Some("(a{oa{sa{sv}}})"),
                move |reply| {
                    let found = reply.and_then(|v| {
                        v.child_value(0).iter().find_map(|entry| {
                            let path = entry.child_value(0);
                            let ifaces = entry.child_value(1);
                            let props = ifaces.iter().find_map(|i| {
                                (i.child_value(0).str() == Some(BLUEZ_ADAPTER_IFACE))
                                    .then(|| i.child_value(1))
                            })?;
                            let powered = glib::VariantDict::new(Some(&props))
                                .lookup_value("Powered", None)
                                .and_then(|v| v.get::<bool>())
                                .unwrap_or(false);
                            Some((path.str()?.to_owned(), powered))
                        })
                    });
                    match found {
                        Some((path, powered)) => {
                            let fresh = adapter.borrow().as_ref().map(|a| a.path.clone())
                                != Some(path.clone());
                            if fresh {
                                let remote =
                                    Remote::new(&conn, BLUEZ_NAME, &path, BLUEZ_ADAPTER_IFACE);
                                let (w2, r2) = (w.clone(), remote.clone());
                                remote.watch(move || {
                                    let w3 = w2.clone();
                                    r2.get_all(move |p| {
                                        if let Some(on) = p.and_then(|p| dict_bool(&p, "Powered")) {
                                            w3.bt_menu.set_powered(on);
                                        }
                                    });
                                });
                                *adapter.borrow_mut() = Some(remote);
                            }
                            w.bluetooth.present(true);
                            // GNOME's subtitle names connected devices.
                            w.bt_menu.attach(&conn);
                            w.bt_menu.set_powered(powered);
                        }
                        None => w.bluetooth.present(false),
                    }
                },
            );
        })
    };
    {
        let w = w.clone();
        watch_name(conn, BLUEZ_NAME, move |owned| {
            if owned {
                refresh();
            } else {
                w.bluetooth.present(false);
            }
        });
    }
    w.bluetooth.on_user_toggle(move |on| {
        if let Some(a) = adapter.borrow().as_ref() {
            a.set("Powered", on.to_variant());
        }
    });
}

/// GNOME Shell's `last-selected-power-profile` (powerProfiles.js
/// `LAST_PROFILE_KEY`): the profile the Power Mode tile returns to from
/// balanced. Held in memory when the schema is not installed.
struct LastProfile {
    settings: Option<gio::Settings>,
    memory: RefCell<String>,
}

impl LastProfile {
    const KEY: &'static str = "last-selected-power-profile";

    fn new() -> Self {
        let settings = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(crate::SHELL_SCHEMA, true))
            .filter(|schema| schema.has_key(Self::KEY))
            .map(|_| gio::Settings::new(crate::SHELL_SCHEMA));
        Self {
            settings,
            memory: RefCell::new(logic::LAST_SELECTED_DEFAULT.to_owned()),
        }
    }

    /// Read live, so an external change (dconf, Settings) is honored.
    fn get(&self) -> String {
        match &self.settings {
            Some(settings) => settings.string(Self::KEY).into(),
            None => self.memory.borrow().clone(),
        }
    }

    fn set(&self, profile: &str) {
        match &self.settings {
            Some(settings) => {
                if settings.string(Self::KEY) != profile {
                    if let Err(error) = settings.set_string(Self::KEY, profile) {
                        eprintln!("tuna-shell-gtk: {} not saved: {error}", Self::KEY);
                    }
                }
            }
            None => *self.memory.borrow_mut() = profile.to_owned(),
        }
    }
}

fn power_profiles(conn: &gio::DBusConnection, w: &Rc<Widgets>, which: usize) {
    let Some(&(name, path, iface)) = PPD.get(which) else {
        return;
    };
    let ppd = Remote::new(conn, name, path, iface);
    let profile = Rc::new(RefCell::new(String::from(logic::BALANCED)));
    let last = Rc::new(LastProfile::new());
    let refresh: Rc<dyn Fn()> = {
        let (ppd, w, profile, last) = (ppd.clone(), w.clone(), profile.clone(), last.clone());
        Rc::new(move || {
            let (w, profile, last) = (w.clone(), profile.clone(), last.clone());
            ppd.get_all(move |props| {
                let Some(active) = props.and_then(|p| dict_string(&p, "ActiveProfile")) else {
                    return;
                };
                w.power_saver.set_profile(Some(&active));
                w.power_mode.present(true);
                w.power_mode.show_state(
                    logic::power_mode_checked(&active),
                    Some(logic::power_mode_label(&active)),
                );
                let icon = logic::power_mode_icon(&active);
                w.power_mode.icon.set_icon_name(Some(icon));
                // The panel shows the profile only when not balanced.
                w.panel_power_profile.set_icon_name(Some(icon));
                w.panel_power_profile
                    .set_visible(logic::power_mode_checked(&active));
                w.power_header.set_icon_name(Some(icon));
                if logic::power_mode_checked(&active) {
                    w.power_header.add_css_class("active");
                } else {
                    w.power_header.remove_css_class("active");
                }
                for (name, _, ornament) in &w.power_items {
                    ornament.set_visible(*name == active);
                }
                if let Some(remembered) = logic::power_mode_remembered(&active) {
                    last.set(remembered);
                }
                *profile.borrow_mut() = active;
            });
        })
    };
    {
        let refresh = refresh.clone();
        ppd.watch(move || refresh());
    }
    {
        let (w, conn) = (w.clone(), conn.clone());
        let tried_next = Rc::new(Cell::new(false));
        let owned_once = Rc::new(Cell::new(false));
        watch_name(&conn.clone(), name, move |owned| {
            if owned {
                owned_once.set(true);
                refresh();
            } else {
                if owned_once.get() {
                    w.power_saver.set_profile(None);
                    w.power_mode.present(false);
                }
                // Fall back to the older name once if this one is absent.
                if !owned_once.get() && !tried_next.replace(true) {
                    power_profiles(&conn, &w, which + 1);
                }
            }
        });
    }
    for (name, button, _) in &w.power_items {
        let (ppd, name, last) = (ppd.clone(), *name, last.clone());
        button.connect_clicked(move |_| {
            if let Some(remembered) = logic::power_mode_remembered(name) {
                last.set(remembered);
            }
            ppd.set("ActiveProfile", name.to_variant());
        });
    }
    {
        let ppd = ppd.clone();
        let last = last.clone();
        w.power_mode.on_user_toggle(move |_| {
            let next = logic::power_mode_after_click(&profile.borrow(), &last.get());
            ppd.set("ActiveProfile", next.to_variant());
        });
    }
}

/// First sysfs backlight (`TUNA_BACKLIGHT_ROOT` overrides the root
/// for tests).
fn backlight() -> Option<(String, PathBuf)> {
    let root = std::env::var_os("TUNA_BACKLIGHT_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys/class/backlight"));
    backlight_for(&root, None)
}

/// Kernel backlights associated with a DRM connector have a cardN-CONNECTOR
/// ancestor (directly or via `device`). Never substitute another monitor.
fn backlight_for(root: &std::path::Path, output: Option<&str>) -> Option<(String, PathBuf)> {
    let mut entries: Vec<_> = std::fs::read_dir(root).ok()?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    let entry = entries.into_iter().find(|entry| {
        output.is_none_or(|output| {
            [entry.path(), entry.path().join("device")]
                .iter()
                .filter_map(|path| std::fs::canonicalize(path).ok())
                .any(|path| {
                    path.ancestors().any(|ancestor| {
                        ancestor
                            .file_name()
                            .and_then(|name| name.to_str())
                            .and_then(|name| name.strip_prefix("card"))
                            .and_then(|name| name.split_once('-'))
                            .is_some_and(|(card, connector)| {
                                !card.is_empty()
                                    && card.chars().all(|c| c.is_ascii_digit())
                                    && connector == output
                            })
                    })
                })
        })
    })?;
    Some((
        entry.file_name().to_string_lossy().into_owned(),
        entry.path(),
    ))
}

#[derive(Clone, Copy)]
pub enum BrightnessStep {
    Up,
    Down,
    Cycle,
}

/// GNOME's brightness keys (brightnessManager.js): step the backlight
/// by a twentieth through asynchronous logind. The callback receives the
/// actual verified level (0..1) for the OSD, or an explicit failure.
pub fn step_brightness_for(
    step: BrightnessStep,
    output: Option<&str>,
    floor: crate::brightness::Floor,
    done: Box<dyn FnOnce(Result<f64, String>)>,
) {
    use std::os::unix::fs::MetadataExt;
    if output.is_some() {
        done(Err(
            "monitor brightness requires compositor-owned native authority".into(),
        ));
        return;
    }
    let root = std::env::var_os("TUNA_BACKLIGHT_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys/class/backlight"));
    let Some((name, dir)) = backlight_for(&root, output) else {
        done(Err("no backlight".into()));
        return;
    };
    let Some(max) = read_u32(&dir.join("max_brightness")) else {
        done(Err("invalid backlight range".into()));
        return;
    };
    let Some(now) = read_u32(&dir.join("brightness")) else {
        done(Err("invalid brightness".into()));
        return;
    };
    let Ok(identity) = std::fs::metadata(&dir) else {
        done(Err("backlight disappeared".into()));
        return;
    };
    let kind = match crate::brightness::BacklightKind::read(&dir.join("type")) {
        Ok(kind) => kind,
        Err(error) => {
            done(Err(error));
            return;
        }
    };
    let current = logic::brightness_percent(now, max);
    let percent = match step {
        BrightnessStep::Up => logic::brightness_step(current, true),
        BrightnessStep::Down => logic::brightness_step(current, false),
        BrightnessStep::Cycle => {
            if current >= 100.0 {
                0.0
            } else {
                logic::brightness_step(current, true)
            }
        }
    };
    let value =
        logic::brightness_value(percent, max, tuna_backlight::floor_value(kind, max, floor));
    let device = crate::brightness::Device {
        name,
        output: output.unwrap_or("").into(),
        owner: None,
        kind,
        path: dir,
        max,
        current: now,
        dev: identity.dev(),
        inode: identity.ino(),
    };
    gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, move |conn| {
        let Ok(conn) = conn else {
            done(Err("system bus unavailable".into()));
            return;
        };
        conn.call(
            Some(LOGIND_NAME),
            LOGIND_SESSION_PATH,
            LOGIND_SESSION_IFACE,
            "SetBrightness",
            Some(&("backlight", device.name.as_str(), value).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
            move |reply| {
                done(reply.map_err(|e| e.to_string()).and_then(|_| {
                    let actual = crate::brightness::readback(&device)?;
                    if actual != value {
                        return Err("backlight readback mismatch".into());
                    }
                    Ok(logic::brightness_percent(actual, device.max) / 100.0)
                }));
            },
        );
    });
}

/// Lift the unassociated (legacy) backlight to `floor` if it is below it:
/// locking with `org.tuna.shell.brightness` `floor` below GNOME's.
pub fn raise_legacy_backlight(floor: crate::brightness::Floor) {
    let Some((name, dir)) = backlight() else {
        return;
    };
    let (Some(max), Some(now)) = (
        read_u32(&dir.join("max_brightness")),
        read_u32(&dir.join("brightness")),
    ) else {
        return;
    };
    let Ok(kind) = crate::brightness::BacklightKind::read(&dir.join("type")) else {
        return;
    };
    let min = tuna_backlight::floor_value(kind, max, floor);
    if now >= min {
        return;
    }
    gio::bus_get(gio::BusType::System, gio::Cancellable::NONE, move |conn| {
        let Ok(conn) = conn else {
            return;
        };
        conn.call(
            Some(LOGIND_NAME),
            LOGIND_SESSION_PATH,
            LOGIND_SESSION_IFACE,
            "SetBrightness",
            Some(&("backlight", name.as_str(), min).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
            |reply| {
                if let Err(e) = reply {
                    eprintln!("tuna-shell-gtk: legacy brightness floor: {e}");
                }
            },
        );
    });
}

fn read_u32(path: &std::path::Path) -> Option<u32> {
    tuna_backlight::scalar(path).ok()
}

/// The brightness row: shown while a backlight is readable, and following
/// it. Without the system bus (`conn` is `None`) the slider cannot write.
fn brightness(
    conn: Option<&gio::DBusConnection>,
    row: &gtk::Box,
    scale: &gtk::Scale,
    controller: &Rc<crate::brightness_service::Controller>,
) {
    use std::os::unix::fs::MetadataExt;
    let legacy = backlight()
        .and_then(|(name, dir)| read_u32(&dir.join("max_brightness")).map(|max| (name, dir, max)));
    let syncing = Rc::new(Cell::new(false));
    let read: Rc<dyn Fn()> = {
        let (row, scale, controller) = (row.clone(), scale.clone(), controller.clone());
        let (legacy, syncing) = (legacy.clone(), syncing.clone());
        Rc::new(move || {
            let level = if controller.has_output(None) {
                controller.level(None).map(|level| 100.0 * level)
            } else {
                legacy.as_ref().and_then(|(_, dir, max)| {
                    read_u32(&dir.join("brightness"))
                        .map(|value| logic::brightness_percent(value, *max))
                })
            };
            row.set_visible(level.is_some());
            if let Some(level) = level {
                syncing.set(true);
                scale.set_value(level);
                syncing.set(false);
            }
        })
    };
    read();
    // The slider follows the backlight only while quick settings show it
    // (#1542): its row's container is mapped. Hidden, nothing reads.
    let anchor: gtk::Widget = row.parent().unwrap_or_else(|| row.clone().upcast());
    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    {
        let (read, timer) = (read.clone(), timer.clone());
        anchor.connect_map(move |_| {
            read();
            if timer.borrow().is_some() {
                return;
            }
            let poll = read.clone();
            *timer.borrow_mut() = Some(glib::timeout_add_local(
                std::time::Duration::from_millis(500),
                move || {
                    poll();
                    glib::ControlFlow::Continue
                },
            ));
        });
    }
    anchor.connect_unmap(move |_| {
        if let Some(id) = timer.borrow_mut().take() {
            id.remove();
        }
    });
    let conn = conn.cloned();
    let controller = controller.clone();
    scale.connect_value_changed(move |s| {
        if syncing.get() {
            return;
        }
        if controller.has_output(None) {
            controller.user(
                None,
                s.value() / 100.0,
                Box::new(|result| {
                    if let Err(e) = result {
                        eprintln!("tuna-shell-gtk: brightness slider: {e}");
                    }
                }),
            );
        } else if let Some((name, dir, max)) = legacy.as_ref() {
            let Some(conn) = conn.as_ref() else {
                eprintln!("tuna-shell-gtk: legacy brightness slider: no system bus");
                return;
            };
            let kind = match crate::brightness::BacklightKind::read(&dir.join("type")) {
                Ok(kind) => kind,
                Err(error) => {
                    eprintln!("tuna-shell-gtk: legacy brightness type: {error}");
                    return;
                }
            };
            let minimum = tuna_backlight::floor_value(kind, *max, controller.floor());
            let value = logic::brightness_value(s.value(), *max, minimum);
            let Ok(identity) = std::fs::metadata(dir) else {
                eprintln!("tuna-shell-gtk: legacy brightness device disappeared");
                return;
            };
            let device = crate::brightness::Device {
                name: name.clone(),
                output: String::new(),
                owner: None,
                kind,
                path: dir.clone(),
                max: *max,
                current: 0,
                dev: identity.dev(),
                inode: identity.ino(),
            };
            if crate::brightness::readback(&device).is_err() {
                eprintln!("tuna-shell-gtk: legacy brightness pre-admission readback rejected");
                return;
            }
            conn.call(
                Some(LOGIND_NAME),
                LOGIND_SESSION_PATH,
                LOGIND_SESSION_IFACE,
                "SetBrightness",
                Some(&("backlight", name.as_str(), value).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
                move |reply| match reply {
                    Err(e) => eprintln!("tuna-shell-gtk: legacy brightness slider: {e}"),
                    Ok(_) => {
                        if crate::brightness::readback(&device) != Ok(value) {
                            eprintln!("tuna-shell-gtk: legacy brightness slider readback mismatch");
                        }
                    }
                },
            );
        }
    });
}

/// Run `wpctl` asynchronously; `done` gets stdout, or `None` when the
/// tool is missing or fails.
fn wpctl(args: &[&str], done: impl FnOnce(Option<String>) + 'static) {
    let mut argv: Vec<&std::ffi::OsStr> = vec![std::ffi::OsStr::new("wpctl")];
    argv.extend(args.iter().map(std::ffi::OsStr::new));
    let proc = match gio::Subprocess::newv(
        &argv,
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    ) {
        Ok(p) => p,
        Err(_) => return done(None),
    };
    let weak = proc.downgrade();
    glib::timeout_add_seconds_local_once(2, move || {
        if let Some(proc) = weak.upgrade() {
            proc.force_exit();
        }
    });
    proc.communicate_utf8_async(None, None::<&gio::Cancellable>, move |res| {
        done(match res {
            Ok((out, _)) => out.map(|s| s.to_string()),
            Err(_) => None,
        })
    });
}

const SINK: &str = "@DEFAULT_AUDIO_SINK@";
const SOURCE: &str = "@DEFAULT_AUDIO_SOURCE@";

/// A quick-settings volume slider and the default node it drives
/// (volume.js `OutputStreamSlider`, `InputStreamSlider`).
#[derive(Clone, Copy, PartialEq)]
enum VolumeSlider {
    Output,
    Microphone,
}

impl VolumeSlider {
    fn node(self) -> &'static str {
        match self {
            Self::Output => SINK,
            Self::Microphone => SOURCE,
        }
    }
}

/// pw-dump --monitor delivers node, metadata and device-route events on
/// the GLib loop. Widget changes happen in that callback, before the next
/// frame, without a status/volume subprocess round trip or polling timer.
struct AudioUi {
    widgets: Rc<Widgets>,
    state: RefCell<crate::audio_state::AudioState>,
    last: RefCell<crate::audio_state::Snapshot>,
    syncing: Cell<bool>,
    process: RefCell<Option<gio::Subprocess>>,
    stopping: Cell<bool>,
    /// Waits for PipeWire's socket after pw-dump found none.
    socket_watch: RefCell<Option<gio::FileMonitor>>,
    sound: Option<gio::Settings>,
    /// Hidden and renamed outputs (`org.tuna.shell.audio-devices`).
    devices: Option<gio::Settings>,
    privacy: Option<gio::Settings>,
    enforcer: RefCell<crate::privacy::Tracker>,
    last_actions: RefCell<Vec<crate::privacy::Action>>,
    last_unclassified_video_sources: RefCell<Vec<u64>>,
    queue: RefCell<crate::privacy::ActionQueue>,
    drain_pending: Cell<bool>,
    output_feedback: RefCell<logic::VolumeFeedback>,
    mic_feedback: RefCell<logic::VolumeFeedback>,
}

/// Where pw-dump finds PipeWire, as libpipewire resolves it:
/// `PIPEWIRE_REMOTE` (a name, or an absolute path), else `pipewire-0`, in
/// `PIPEWIRE_RUNTIME_DIR`, else `XDG_RUNTIME_DIR`. `None` without a
/// directory.
fn pipewire_socket(var: impl Fn(&str) -> Option<String>) -> Option<std::path::PathBuf> {
    let set = |key: &str| var(key).filter(|value| !value.is_empty());
    let remote = std::path::PathBuf::from(set("PIPEWIRE_REMOTE").unwrap_or("pipewire-0".into()));
    if remote.is_absolute() {
        return Some(remote);
    }
    let dir = set("PIPEWIRE_RUNTIME_DIR").or_else(|| set("XDG_RUNTIME_DIR"))?;
    Some(std::path::PathBuf::from(dir).join(remote))
}

/// Run `appeared` once when `path` is created (or moved or renamed into
/// place) in its directory, from the inotify watch GLib's directory
/// monitor places, on the thread-default context; at once (on that
/// context) when it exists by the time the watch is in place. `None` when
/// the directory cannot be watched.
fn when_created(
    path: &std::path::Path,
    appeared: impl FnOnce() + 'static,
) -> Option<gio::FileMonitor> {
    let name = path.file_name()?.to_owned();
    let monitor = gio::File::for_path(path.parent()?)
        .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        .ok()?;
    let appeared = Rc::new(RefCell::new(Some(appeared)));
    let fire = {
        let appeared = appeared.clone();
        move |monitor: &gio::FileMonitor| {
            monitor.cancel();
            let appeared = appeared.borrow_mut().take();
            if let Some(appeared) = appeared {
                appeared();
            }
        }
    };
    let named = move |file: Option<&gio::File>| {
        file.and_then(|file| file.basename())
            .is_some_and(|base| base.as_os_str() == name.as_os_str())
    };
    let on_event = fire.clone();
    monitor.connect_changed(move |monitor, file, other, event| {
        let landed = match event {
            gio::FileMonitorEvent::Created | gio::FileMonitorEvent::MovedIn => named(Some(file)),
            gio::FileMonitorEvent::Renamed => named(other),
            _ => false,
        };
        if landed {
            on_event(monitor);
        }
    });
    // Created between the caller's look and the watch.
    if path.exists() {
        let monitor = monitor.clone();
        glib::MainContext::ref_thread_default().spawn_local(async move { fire(&monitor) });
    }
    Some(monitor)
}

/// Dispatch budget per enforcement tick. Graphs are small; on a
/// pathological one the remainder stays queued and drains on later
/// ticks instead of being dropped.
const MAX_PRIVACY_ACTIONS: usize = 64;

/// The privacy kill-switches, when the schema is installed. Missing
/// schemas (or keys) read as no settings object, and enforcement
/// then plans nothing — like an unreachable service.
fn privacy_settings() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup("org.gnome.desktop.privacy", true)?;
    Some(gio::Settings::new("org.gnome.desktop.privacy"))
}

/// One kill-switch without a critical log when an older schema
/// lacks the key.
fn privacy_bool(settings: &gio::Settings, key: &str) -> bool {
    if settings
        .settings_schema()
        .is_none_or(|schema| !schema.has_key(key))
    {
        return false;
    }
    settings.boolean(key)
}

/// Current kill-switch policy (all-allowed without settings).
fn privacy_policy(settings: Option<&gio::Settings>) -> tuna_shell_host::settings::PrivacyPolicy {
    use tuna_shell_host::settings::PrivacyPolicy;
    let Some(settings) = settings else {
        return PrivacyPolicy::default();
    };
    PrivacyPolicy {
        camera_disabled: privacy_bool(settings, "disable-camera"),
        microphone_disabled: privacy_bool(settings, "disable-microphone"),
        sound_output_disabled: privacy_bool(settings, "disable-sound-output"),
    }
}

impl AudioUi {
    fn refresh_volume_limit(&self) {
        let limit = crate::media_keys::output_limit(self.sound.as_ref());
        self.syncing.set(true);
        self.widgets.volume.clear_marks();
        self.widgets.volume.set_range(0.0, limit);
        if limit > 100.0 {
            self.widgets
                .volume
                .add_mark(100.0, gtk::PositionType::Bottom, None);
        }
        if let Some((percent, muted)) = self.last.borrow().sink {
            self.widgets
                .volume
                .set_value(if muted { 0.0 } else { percent });
        }
        self.syncing.set(false);
    }

    fn feedback(&self, slider: VolumeSlider) -> &RefCell<logic::VolumeFeedback> {
        match slider {
            VolumeSlider::Output => &self.output_feedback,
            VolumeSlider::Microphone => &self.mic_feedback,
        }
    }

    /// The last known level and mute of the slider's own stream.
    fn level(&self, slider: VolumeSlider) -> Option<(f64, bool)> {
        let last = self.last.borrow();
        match slider {
            VolumeSlider::Output => last.sink,
            VolumeSlider::Microphone => last.source,
        }
    }

    /// GNOME's `_notifyVolumeChange` for a slider's stream.
    fn sound_slider(slider: VolumeSlider, muted: bool) {
        let stream = match slider {
            VolumeSlider::Output => crate::sound_feedback::Stream::Sink { muted },
            VolumeSlider::Microphone => crate::sound_feedback::Stream::Source,
        };
        crate::sound_feedback::volume(stream, false, true);
    }

    /// A slider's drag ended.
    fn slider_drag_end(&self, slider: VolumeSlider) {
        if self.feedback(slider).borrow_mut().drag_end() {
            if let Some((_, muted)) = self.level(slider) {
                Self::sound_slider(slider, muted);
            }
        }
    }

    /// One slider write landed (`muted`: its node's state read back, None
    /// when a step failed).
    fn slider_write_landed(
        &self,
        slider: VolumeSlider,
        in_drag: bool,
        changed: bool,
        muted: Option<bool>,
    ) {
        let play = self
            .feedback(slider)
            .borrow_mut()
            .write_finished(in_drag, changed);
        if let (true, Some(muted)) = (play, muted) {
            Self::sound_slider(slider, muted);
        }
    }

    fn update(self: &Rc<Self>, snapshot: crate::audio_state::Snapshot) {
        crate::sound_feedback::set_sink_running(snapshot.sink_running);
        crate::sound_feedback::set_source_running(snapshot.source_running);
        crate::sound_feedback::set_own_playing(
            crate::sound_feedback::feedback_process_id()
                .is_some_and(|pid| self.state.borrow().default_sink_has_running_process(pid)),
        );
        if *self.last.borrow() == snapshot {
            return;
        }
        let w = &self.widgets;
        self.syncing.set(true);
        if let Some((percent, muted)) = snapshot.sink {
            if let Some(row) = w.volume.parent() {
                row.set_visible(true);
            }
            w.panel_volume
                .set_icon_name(Some(logic::volume_icon(percent, muted)));
            w.panel_volume.set_visible(true);
            w.volume.set_value(if muted { 0.0 } else { percent });
            w.mute.set_icon_name(if muted {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            });
        } else {
            if let Some(row) = w.volume.parent() {
                row.set_visible(false);
            }
            w.panel_volume.set_visible(false);
        }
        let recording = snapshot.recording && snapshot.source.is_some();
        w.mic_row.set_visible(recording);
        w.panel_mic.set_visible(recording);
        w.panel_camera.set_visible(snapshot.camera_in_use);
        if let Some((percent, muted)) = snapshot.source {
            let icon = logic::mic_icon(percent, muted);
            w.panel_mic.set_icon_name(Some(icon));
            if muted {
                w.panel_mic.remove_css_class("privacy-indicator");
            } else {
                w.panel_mic.add_css_class("privacy-indicator");
            }
            w.mic_mute.set_icon_name(icon);
            w.mic_mute
                .update_property(&[gtk::accessible::Property::Label(if muted {
                    "Unmute"
                } else {
                    "Mute"
                })]);
            w.mic.set_value(if muted { 0.0 } else { percent });
        }
        self.syncing.set(false);
        if snapshot.recording != self.last.borrow().recording {
            eprintln!("tuna-shell-gtk: audio recording event {recording}");
            if let Some(panel) = w.panel_mic.ancestor(gtk::Window::static_type()) {
                panel.add_tick_callback(move |_, _| {
                    eprintln!("tuna-shell-gtk: audio recording frame {recording}");
                    glib::ControlFlow::Break
                });
            }
        }
        // Keep menu actors alive on volume/recording events; rebuild only
        // when the set or selection of output routes actually changes.
        if snapshot.outputs != self.last.borrow().outputs {
            self.rebuild_outputs(&snapshot.outputs);
            self.publish_available_outputs(&snapshot.outputs);
        }
        if snapshot.inputs != self.last.borrow().inputs {
            self.rebuild_inputs(&snapshot.inputs);
        }
        *self.last.borrow_mut() = snapshot;
    }

    /// Fill the sound input menu (the microphone slider's), as the output
    /// menu is filled. The menu is offered with more than one input.
    fn rebuild_inputs(self: &Rc<Self>, inputs: &[crate::audio_state::Output]) {
        let w = &self.widgets;
        while let Some(child) = w.input_list.first_child() {
            w.input_list.remove(&child);
        }
        for input in inputs {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.append(&gtk::Image::from_icon_name(
                "audio-input-microphone-symbolic",
            ));
            let label = gtk::Label::new(Some(&input.name));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.append(&label);
            let check = gtk::Image::from_icon_name("ornament-check-symbolic");
            check.set_visible(input.selected);
            row.append(&check);
            let button = gtk::Button::builder().child(&row).build();
            button.add_css_class("qs-menu-item");
            button.update_property(&[gtk::accessible::Property::Label(&input.name)]);
            let input = input.clone();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |b| {
                if let Some(popover) = b
                    .ancestor(gtk::Popover::static_type())
                    .and_downcast::<gtk::Popover>()
                {
                    popover.popdown();
                }
                // A source that vanished since the menu was built is a no-op.
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                if !crate::audio_state::still_listed(&ui.last.borrow().inputs, &input) {
                    return;
                }
                let source = input.sink.to_string();
                if let (Some(device), Some((index, profile_device))) = (input.device, input.route) {
                    let params =
                        format!("{{ index: {index}, device: {profile_device}, save: true }}");
                    audio_command(
                        &["pw-cli", "set-param", &device.to_string(), "Route", &params],
                        move |ok| {
                            if ok {
                                wpctl(&["set-default", &source], |_| {});
                            }
                        },
                    );
                } else {
                    wpctl(&["set-default", &source], |_| {});
                }
            });
            w.input_list.append(&button);
        }
        w.input_arrow.set_visible(inputs.len() > 1);
    }

    /// Fill the sound output menu: the outputs the user has not hidden
    /// (the one in use always stays), under their custom names
    /// (`audio_devices`). GNOME offers the menu with more than one row.
    fn rebuild_outputs(&self, outputs: &[crate::audio_state::Output]) {
        let w = &self.widgets;
        let prefs = self
            .devices
            .as_ref()
            .map(crate::audio_devices::Prefs::read)
            .unwrap_or_default();
        let rows = crate::audio_devices::present(outputs, &prefs);
        while let Some(child) = w.sound_list.first_child() {
            w.sound_list.remove(&child);
        }
        for shown in &rows {
            let output = &shown.output;
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.append(&gtk::Image::from_icon_name(logic::sink_icon(&output.name)));
            let label = gtk::Label::new(Some(&shown.label));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.append(&label);
            let check = gtk::Image::from_icon_name("ornament-check-symbolic");
            check.set_visible(output.selected);
            row.append(&check);
            let button = gtk::Button::builder().child(&row).build();
            button.add_css_class("qs-menu-item");
            button.update_property(&[gtk::accessible::Property::Label(&shown.label)]);
            let output = output.clone();
            button.connect_clicked(move |b| {
                if let Some(popover) = b
                    .ancestor(gtk::Popover::static_type())
                    .and_downcast::<gtk::Popover>()
                {
                    popover.popdown();
                }
                let sink = output.sink.to_string();
                if let (Some(device), Some((index, profile_device))) = (output.device, output.route)
                {
                    // Route is a device parameter, while wpctl's default
                    // is a node. Set the physical port before the default.
                    let params =
                        format!("{{ index: {index}, device: {profile_device}, save: true }}");
                    audio_command(
                        &["pw-cli", "set-param", &device.to_string(), "Route", &params],
                        move |ok| {
                            if ok {
                                wpctl(&["set-default", &sink], |_| {});
                            }
                        },
                    );
                } else {
                    wpctl(&["set-default", &sink], |_| {});
                }
            });
            w.sound_list.append(&button);
        }
        w.sound_arrow.set_visible(rows.len() > 1);
    }

    /// Keep `available-output-names` listing the outputs' original
    /// names, for the user to copy into the hide and rename keys.
    fn publish_available_outputs(&self, outputs: &[crate::audio_state::Output]) {
        let Some(devices) = self.devices.as_ref() else {
            return;
        };
        let names = crate::audio_devices::available_names(outputs);
        if names.is_empty() {
            return;
        }
        let stored: Vec<String> = devices
            .strv("available-output-names")
            .into_iter()
            .map(String::from)
            .collect();
        if stored != names {
            let _ = devices.set_strv("available-output-names", names);
        }
    }

    /// Enforce the privacy kill-switches against the latest graph:
    /// mute what the policy requires, cut apps off the camera, and
    /// unmute on explicit restore. Runs on every graph event and on
    /// every settings change, so a bypass attempt (or a respawning
    /// node) is answered within one event. Each tick dispatches at
    /// most [`MAX_PRIVACY_ACTIONS`] steps through the bounded async
    /// helpers; the rest stays queued and drains on later ticks, and
    /// failed steps schedule a retry — the tracker retains restore
    /// ownership until the graph observes the unmute, so deferred or
    /// failed work is never forgotten. Only a changed step set is
    /// logged, so a steady state stays silent.
    fn enforce_privacy(self: &Rc<Self>) {
        let policy = privacy_policy(self.privacy.as_ref());
        let scan = self.state.borrow().privacy_scan(&policy);
        if !scan.authoritative || scan.cookie.is_none() {
            // A retry cleared the cache or its initial dump is incomplete.
            // Preserve both restore ownership and queued intent until the
            // restarted monitor publishes a complete graph baseline.
            return;
        }
        if scan.unclassified_video_sources != *self.last_unclassified_video_sources.borrow() {
            if !scan.unclassified_video_sources.is_empty() {
                eprintln!("tuna-shell-gtk: camera policy left unclassified video sources intact: {:?}; provider provenance unavailable", scan.unclassified_video_sources);
            }
            *self.last_unclassified_video_sources.borrow_mut() =
                scan.unclassified_video_sources.clone();
        }
        let planned = self.enforcer.borrow_mut().plan(&scan);
        if planned != *self.last_actions.borrow() {
            if !planned.is_empty() {
                eprintln!("tuna-shell-gtk: privacy enforcement {planned:?}");
            }
            *self.last_actions.borrow_mut() = planned.clone();
        }
        let batch = {
            let mut queue = self.queue.borrow_mut();
            queue.offer(planned);
            queue.take(MAX_PRIVACY_ACTIONS)
        };
        let cookie = scan.cookie.expect("validated Core cookie");
        for action in batch {
            self.enforcer.borrow_mut().dispatched(&action);
            let Some(serial) = scan.serials.get(&action.node()).copied() else {
                self.queue.borrow_mut().report(&action, false);
                continue;
            };
            let weak = Rc::downgrade(self);
            crate::privacy::run_async(action, cookie, serial, move |ok| {
                if let Some(ui) = weak.upgrade() {
                    ui.enforcer
                        .borrow_mut()
                        .completed_for(&action, Some(cookie), serial, ok);
                    let current = ui
                        .state
                        .borrow()
                        .privacy_scan(&privacy_policy(ui.privacy.as_ref()));
                    let replaced = crate::privacy::completion_needs_replan(
                        &current,
                        action.node(),
                        cookie,
                        serial,
                    );
                    if ui.queue.borrow_mut().report(&action, ok) || replaced {
                        ui.schedule_drain();
                    }
                }
            });
        }
        if !self.queue.borrow().is_empty() {
            self.schedule_drain();
        }
    }

    /// Run enforcement again shortly, coalesced: at most one drain
    /// tick is ever pending, and it re-plans from the live graph, so
    /// queued work drains without depending on future graph events.
    fn schedule_drain(self: &Rc<Self>) {
        if self.drain_pending.get() {
            return;
        }
        self.drain_pending.set(true);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
            if let Some(ui) = weak.upgrade() {
                ui.drain_pending.set(false);
                ui.enforce_privacy();
            }
        });
    }

    fn retry(self: &Rc<Self>) {
        if let Some(process) = self.process.borrow_mut().take() {
            process.force_exit();
        }
        *self.state.borrow_mut() = crate::audio_state::AudioState::default();
        self.update(crate::audio_state::Snapshot::default());
        if self.stopping.get() {
            return;
        }
        // Without PipeWire's socket a new pw-dump only fails again: start it
        // when the socket appears, through one inotify watch on its
        // directory, instead of every 2 s (#503). A socket that exists (a
        // pw-dump that failed for another reason) or a directory that
        // cannot be watched keeps the 2 s retry.
        if let Some(socket) = pipewire_socket(|key| std::env::var(key).ok()) {
            if !socket.exists() {
                let weak = Rc::downgrade(self);
                let watch = when_created(&socket, move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.socket_watch.take();
                        ui.start();
                    }
                });
                if watch.is_some() {
                    *self.socket_watch.borrow_mut() = watch;
                    return;
                }
            }
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local_once(2, move || {
            if let Some(ui) = weak.upgrade() {
                ui.start();
            }
        });
    }

    fn start(self: &Rc<Self>) {
        if self.stopping.get() {
            return;
        }
        let launcher = gio::SubprocessLauncher::new(
            gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
        );
        let parent = std::process::id() as libc::pid_t;
        // This callback runs between fork and exec. It uses only Linux
        // syscalls, without allocating or touching GLib/thread locks.
        launcher.set_child_setup(move || unsafe {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) != 0
                || libc::getppid() != parent
            {
                libc::_exit(127);
            }
        });
        match launcher.spawn(&[
            "pw-dump".as_ref(),
            "--monitor".as_ref(),
            "--no-colors".as_ref(),
        ]) {
            Ok(process) => {
                let Some(stream) = process.stdout_pipe() else {
                    self.retry();
                    return;
                };
                *self.process.borrow_mut() = Some(process);
                self.read(stream);
            }
            Err(_) => self.retry(),
        }
    }

    fn read(self: &Rc<Self>, stream: gio::InputStream) {
        let ui = self.clone();
        let next = stream.clone();
        stream.read_bytes_async(
            65536,
            glib::Priority::DEFAULT,
            None::<&gio::Cancellable>,
            move |result| {
                if ui.stopping.get() {
                    return;
                }
                let Ok(bytes) = result else {
                    ui.retry();
                    return;
                };
                if bytes.is_empty() {
                    ui.retry();
                    return;
                }
                let changed = ui.state.borrow_mut().feed(bytes.as_ref());
                match changed {
                    Ok(true) => {
                        let snapshot = ui.state.borrow().snapshot();
                        ui.update(snapshot);
                        ui.enforce_privacy();
                    }
                    Ok(false) => {}
                    Err(e) => {
                        eprintln!("tuna-shell-gtk: {e}");
                        ui.retry();
                        return;
                    }
                }
                ui.read(next);
            },
        );
    }
}

fn audio_command(args: &[&str], done: impl FnOnce(bool) + 'static) {
    let argv: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
    let Ok(process) = gio::Subprocess::newv(
        &argv,
        gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE,
    ) else {
        done(false);
        return;
    };
    process
        .clone()
        .wait_check_async(None::<&gio::Cancellable>, move |result| {
            done(result.is_ok())
        });
    let weak = process.downgrade();
    glib::timeout_add_seconds_local_once(2, move || {
        if let Some(process) = weak.upgrade() {
            process.force_exit();
        }
    });
}

/// `StreamSlider`: writes the level, mutes at zero and unmutes above it
/// (`_sliderChanged`), and sounds the feedback.
fn connect_volume_slider(ui: &Rc<AudioUi>, scale: &gtk::Scale, slider: VolumeSlider) {
    let node = slider.node();
    {
        let ui = ui.clone();
        scale.connect_value_changed(move |s| {
            if ui.syncing.get() {
                return;
            }
            let value = s.value();
            let changed = ui
                .level(slider)
                .is_some_and(|(old, _)| (old - value).abs() > 0.01);
            let mute = if value <= 0.0 { "1" } else { "0" };
            let (output, limit) = match slider {
                VolumeSlider::Output => (true, crate::media_keys::output_limit(ui.sound.as_ref())),
                VolumeSlider::Microphone => (false, 100.0),
            };
            // A balance set in Settings needs a write per channel.
            let balanced = ui
                .state
                .borrow()
                .balanced_volume_write(output, value.clamp(0.0, limit));
            let in_drag = ui.feedback(slider).borrow_mut().write_started();
            let ui = ui.clone();
            let landed = move |muted: Option<bool>| {
                ui.slider_write_landed(slider, in_drag, changed, muted);
            };
            let written = move |result: Option<String>| {
                if result.is_none() {
                    landed(None);
                    return;
                }
                crate::media_keys::wpctl(&["set-mute", node, mute], move |result| {
                    if result.is_none() {
                        landed(None);
                        return;
                    }
                    crate::media_keys::wpctl(&["get-volume", node], move |result| {
                        landed(
                            result
                                .as_deref()
                                .and_then(crate::media_keys::parse_volume)
                                .map(|(_, muted)| muted),
                        );
                    });
                });
            };
            if let Some(args) = balanced {
                let args = args.each_ref().map(String::as_str);
                crate::media_keys::audio_command("pw-cli", &args, written);
            } else {
                let level = logic::wpctl_volume_arg_with_limit(value, limit);
                crate::media_keys::wpctl(&["set-volume", node, &level], written);
            }
        });
    }
    // GNOME's slider emits drag-begin when the press is recognised, before
    // the handle moves (js/ui/slider.js `_onPanBegin`); GtkRange moves the
    // value from its own click gesture first, so the press is seen here in
    // the capture phase.
    let drag = gtk::EventControllerLegacy::new();
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(ui);
    drag.connect_event(move |_, event| {
        if let Some(ui) = weak.upgrade() {
            match event.event_type() {
                gtk::gdk::EventType::ButtonPress | gtk::gdk::EventType::TouchBegin => {
                    ui.feedback(slider).borrow_mut().drag_begin();
                }
                gtk::gdk::EventType::ButtonRelease
                | gtk::gdk::EventType::TouchEnd
                | gtk::gdk::EventType::TouchCancel => ui.slider_drag_end(slider),
                _ => {}
            }
        }
        glib::Propagation::Proceed
    });
    scale.add_controller(drag);
    // A drag the menu's closing cuts short still ends (slider.js ends its
    // pan on a broken grab too).
    let weak = Rc::downgrade(ui);
    scale.connect_unmap(move |_| {
        if let Some(ui) = weak.upgrade() {
            ui.slider_drag_end(slider);
        }
    });
}

fn audio(w: &Rc<Widgets>) {
    // Hide initial default actors until the first complete graph arrives.
    if let Some(row) = w.volume.parent() {
        row.set_visible(false);
    }
    w.panel_volume.set_visible(false);
    w.mic_row.set_visible(false);
    w.panel_mic.set_visible(false);
    w.panel_camera.set_visible(false);
    w.sound_arrow.set_visible(false);
    w.input_arrow.set_visible(false);
    let ui = Rc::new(AudioUi {
        widgets: w.clone(),
        state: RefCell::default(),
        last: RefCell::default(),
        syncing: Cell::new(false),
        process: RefCell::new(None),
        stopping: Cell::new(false),
        socket_watch: RefCell::new(None),
        sound: crate::media_keys::sound_settings(),
        devices: crate::app_integration::settings_with_keys(
            crate::audio_devices::SCHEMA,
            &[
                "excluded-output-names",
                "available-output-names",
                "output-names-map",
                "migrated",
            ],
        ),
        privacy: privacy_settings(),
        enforcer: RefCell::default(),
        last_actions: RefCell::default(),
        last_unclassified_video_sources: RefCell::default(),
        queue: RefCell::default(),
        drain_pending: Cell::new(false),
        output_feedback: RefCell::default(),
        mic_feedback: RefCell::default(),
    });
    if let Some(privacy) = ui.privacy.as_ref() {
        let weak = Rc::downgrade(&ui);
        privacy.connect_changed(None::<&str>, move |_, _| {
            if let Some(ui) = weak.upgrade() {
                ui.enforce_privacy();
            }
        });
    }
    if let Some(devices) = ui.devices.as_ref() {
        crate::audio_devices::migrate(devices);
        let weak = Rc::downgrade(&ui);
        devices.connect_changed(None, move |_, key| {
            if key == "available-output-names" {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                let outputs = ui.last.borrow().outputs.clone();
                ui.rebuild_outputs(&outputs);
            }
        });
    }
    ui.refresh_volume_limit();
    if let Some(sound) = ui.sound.as_ref() {
        let weak = Rc::downgrade(&ui);
        sound.connect_changed(Some("allow-volume-above-100-percent"), move |_, _| {
            if let Some(ui) = weak.upgrade() {
                ui.refresh_volume_limit();
            }
        });
    }
    connect_volume_slider(&ui, &w.volume, VolumeSlider::Output);
    connect_volume_slider(&ui, &w.mic, VolumeSlider::Microphone);
    w.mute
        .connect_clicked(|_| wpctl(&["set-mute", SINK, "toggle"], |_| {}));
    {
        let ui = ui.clone();
        w.mic_mute.connect_clicked(move |_| {
            if ui.last.borrow().source.is_some_and(|(v, m)| m && v <= 0.0) {
                wpctl(&["set-volume", SOURCE, "0.25"], |_| {
                    wpctl(&["set-mute", SOURCE, "toggle"], |_| {})
                });
            } else {
                wpctl(&["set-mute", SOURCE, "toggle"], |_| {});
            }
        });
    }
    if let Some(app) = gio::Application::default() {
        let weak = Rc::downgrade(&ui);
        app.connect_shutdown(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.stopping.set(true);
                if let Some(p) = ui.process.borrow_mut().take() {
                    p.force_exit();
                }
            }
        });
    }
    ui.start();
}

#[cfg(test)]
mod power_saver_tests {
    use super::*;

    #[test]
    fn only_the_power_saver_profile_of_a_present_daemon_counts() {
        let power_saver = PowerSaver::default();
        // The daemon may answer before anything follows.
        power_saver.set_profile(Some("power-saver"));
        let seen = Rc::new(RefCell::new(Vec::new()));
        let log = seen.clone();
        power_saver.follow(move |on| log.borrow_mut().push(on));
        assert_eq!(*seen.borrow(), [true]);
        power_saver.set_profile(Some("power-saver"));
        assert_eq!(*seen.borrow(), [true]);
        power_saver.set_profile(Some("balanced"));
        power_saver.set_profile(Some("performance"));
        assert_eq!(*seen.borrow(), [true, false]);
        power_saver.set_profile(Some("power-saver"));
        // The daemon went away.
        power_saver.set_profile(None);
        assert_eq!(*seen.borrow(), [true, false, true, false]);
    }
}

#[cfg(test)]
mod monitor_backlight_tests {
    use super::*;
    #[test]
    fn monitor_brightness_never_uses_a_different_connectors_backlight() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("backlight");
        std::fs::create_dir_all(&root).unwrap();
        for (name, connector) in [("aaa-external", "HDMI-A-1"), ("intel-backlight", "eDP-1")] {
            let path = root.join(name);
            let device = temp.path().join(format!("drm/card0-{connector}"));
            std::fs::create_dir_all(&path).unwrap();
            std::fs::create_dir_all(&device).unwrap();
            symlink(device, path.join("device")).unwrap();
        }
        assert_eq!(
            backlight_for(&root, Some("eDP-1")).unwrap().0,
            "intel-backlight"
        );
        assert_eq!(
            backlight_for(&root, Some("HDMI-A-1")).unwrap().0,
            "aaa-external"
        );
        assert!(backlight_for(&root, Some("DP-2")).is_none());
    }
}

/// UPower's aggregate display device describes all laptop batteries
/// together (GNOME 51 `status/system.js` `PowerToggle` and `Indicator`).
fn battery(conn: &gio::DBusConnection, w: &Rc<Widgets>) {
    const NAME: &str = "org.freedesktop.UPower";
    let remote = Remote::new(
        conn,
        NAME,
        "/org/freedesktop/UPower/devices/DisplayDevice",
        "org.freedesktop.UPower.Device",
    );
    let settings = crate::settings(crate::INTERFACE_SCHEMA).filter(|settings| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key("show-battery-percentage"))
    });
    let gauge_settings = crate::settings(crate::battery_gauge::SCHEMA);
    let refresh: Rc<dyn Fn()> = {
        let (remote, w, settings) = (remote.clone(), w.clone(), settings.clone());
        let gauge_settings = gauge_settings.clone();
        Rc::new(move || {
            let (w, settings) = (w.clone(), settings.clone());
            let gauge = gauge_settings
                .as_ref()
                .is_some_and(|s| s.boolean(crate::battery_gauge::KEY));
            remote.get_all(move |props| {
                // A battery or a UPS (`Type` 2 or 3), as GNOME's "Do we
                // have batteries or a UPS?".
                let present = props.as_ref().is_some_and(|p| {
                    dict_bool(p, "IsPresent").unwrap_or(false)
                        && matches!(
                            p.lookup_value("Type", None).and_then(|v| v.get::<u32>()),
                            Some(2 | 3)
                        )
                });
                w.panel_battery.set_visible(present);
                w.power_item.set_visible(present);
                // Without a battery the panel shows the power icon instead.
                w.panel_shutdown.set_visible(!present);
                let Some(props) = props.filter(|_| present) else {
                    return;
                };
                let number = |key: &str| props.lookup_value(key, None);
                let battery = crate::battery::Battery {
                    percentage: number("Percentage")
                        .and_then(|v| v.get::<f64>())
                        .unwrap_or(0.0),
                    state: number("State").and_then(|v| v.get::<u32>()).unwrap_or(0),
                    time_to_empty: number("TimeToEmpty")
                        .and_then(|v| v.get::<i64>())
                        .unwrap_or(0),
                    time_to_full: number("TimeToFull")
                        .and_then(|v| v.get::<i64>())
                        .unwrap_or(0),
                    charge_threshold: dict_bool(&props, "ChargeThresholdEnabled").unwrap_or(false),
                };
                // GNOME falls back to UPower's own IconName, never to
                // GThemedIcon's dash-stripped default fallbacks.
                let icon_name = battery.icon();
                let fallback = props
                    .lookup_value("IconName", None)
                    .and_then(|v| v.get::<String>())
                    .filter(|name| !name.is_empty());
                let mut names = vec![icon_name.as_str()];
                names.extend(fallback.as_deref());
                let icon = gio::ThemedIcon::from_names(&names);
                let title = battery.title();
                w.battery_icon.set_from_gicon(&icon);
                w.battery_percentage.set_text(&title);
                w.battery_percentage.set_visible(
                    settings
                        .as_ref()
                        .is_some_and(|s| s.boolean("show-battery-percentage")),
                );
                // GNOME shows the state and time left nowhere in the shell;
                // the panel's battery keeps them as its tooltip and name.
                let summary = battery.summary();
                w.panel_battery.set_tooltip_text(Some(&summary));
                w.battery_icon
                    .update_property(&[gtk::accessible::Property::Label(&summary)]);
                w.power_item_icon.set_from_gicon(&icon);
                w.power_item_label.set_text(&title);
                w.power_item
                    .update_property(&[gtk::accessible::Property::Label(&title)]);
                w.battery_gauge.show(&battery, gauge, &summary);
                w.power_item_gauge.show(&battery, gauge, &title);
            });
        })
    };
    {
        let refresh = refresh.clone();
        remote.watch(move || refresh());
    }
    if let Some(settings) = settings {
        let refresh = refresh.clone();
        settings.connect_changed(Some("show-battery-percentage"), move |_, _| refresh());
    }
    if let Some(gauge_settings) = gauge_settings {
        let refresh = refresh.clone();
        gauge_settings.connect_changed(Some(crate::battery_gauge::KEY), move |_, _| refresh());
        std::mem::forget(gauge_settings);
    }
    if let Some(a11y) = crate::settings(crate::battery_gauge::A11Y_SCHEMA) {
        if a11y
            .settings_schema()
            .is_some_and(|s| s.has_key(crate::battery_gauge::HIGH_CONTRAST_KEY))
        {
            let refresh = refresh.clone();
            a11y.connect_changed(
                Some(crate::battery_gauge::HIGH_CONTRAST_KEY),
                move |_, _| refresh(),
            );
            std::mem::forget(a11y);
        }
    }
    // UPower gone answers no properties: no battery, the power icon.
    watch_name(conn, NAME, move |_| refresh());
}

#[cfg(test)]
mod pipewire_socket_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn the_socket_resolves_as_libpipewire_does() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            pipewire_socket(env(&[("XDG_RUNTIME_DIR", "/run/user/7")])),
            Some("/run/user/7/pipewire-0".into())
        );
        assert_eq!(
            pipewire_socket(env(&[
                ("XDG_RUNTIME_DIR", "/run/user/7"),
                ("PIPEWIRE_RUNTIME_DIR", "/pw"),
                ("PIPEWIRE_REMOTE", "pipewire-1"),
            ])),
            Some("/pw/pipewire-1".into())
        );
        assert_eq!(
            pipewire_socket(env(&[("PIPEWIRE_REMOTE", "/elsewhere/pw")])),
            Some("/elsewhere/pw".into())
        );
        assert_eq!(pipewire_socket(env(&[])), None);
    }

    /// Iterate the thread-default context until `done` or `limit`.
    fn run_until(context: &glib::MainContext, limit: Duration, done: &dyn Fn() -> bool) {
        let deadline = Instant::now() + limit;
        while !done() && Instant::now() < deadline {
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    /// #503: pw-dump restarts when PipeWire's socket is created, from the
    /// directory watch, instead of every 2 s while there is none.
    #[test]
    fn a_created_socket_restarts_at_once_and_nothing_before() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("pipewire-0");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let fired = Rc::new(Cell::new(0));
                let count = fired.clone();
                let _watch = when_created(&socket, move || count.set(count.get() + 1))
                    .expect("a temporary directory can be watched");
                std::fs::write(dir.path().join("pipewire-0.lock"), b"").unwrap();
                run_until(&context, Duration::from_millis(300), &|| fired.get() > 0);
                assert_eq!(fired.get(), 0, "another name is not the socket");

                let created = Instant::now();
                std::os::unix::net::UnixListener::bind(&socket).unwrap();
                run_until(&context, Duration::from_secs(5), &|| fired.get() > 0);
                assert_eq!(fired.get(), 1, "the socket's creation restarts pw-dump");
                assert!(
                    created.elapsed() < Duration::from_secs(1),
                    "well before the former 2 s retry: {:?}",
                    created.elapsed()
                );
                std::fs::remove_file(&socket).unwrap();
                std::os::unix::net::UnixListener::bind(&socket).unwrap();
                run_until(&context, Duration::from_millis(300), &|| fired.get() > 1);
                assert_eq!(fired.get(), 1, "one restart per watch");
            })
            .unwrap();
    }

    #[test]
    fn a_socket_that_is_already_there_restarts_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("pipewire-0");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let fired = Rc::new(Cell::new(false));
                let set = fired.clone();
                let _watch = when_created(&socket, move || set.set(true)).unwrap();
                run_until(&context, Duration::from_secs(5), &|| fired.get());
                assert!(fired.get());
            })
            .unwrap();
    }
}

#[cfg(test)]
mod bus_watch_tests {
    use super::*;
    use std::io::BufRead;
    use std::time::{Duration, Instant};

    /// Iterate the thread-default context until `done` or `limit`.
    fn run_until(context: &glib::MainContext, limit: Duration, done: &dyn Fn() -> bool) {
        let deadline = Instant::now() + limit;
        while !done() && Instant::now() < deadline {
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    /// Session end: the bus goes away under a watch, and GLib reports the
    /// name vanished with a NULL connection. gio's own watcher panicked
    /// there (`tuna-privacy-portal` at logout, the lifecycle lane's
    /// V-NOPANIC); this one reports it.
    #[test]
    fn a_closed_bus_reports_the_name_vanished() {
        let mut daemon = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("the test needs dbus-daemon");
        let mut address = String::new();
        std::io::BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let connection = gio::DBusConnection::for_address_sync(
                    address.trim(),
                    gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                        | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                    None,
                    None::<&gio::Cancellable>,
                )
                .unwrap();
                let (appeared, vanished) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
                let watch = {
                    let (appeared, vanished) = (appeared.clone(), vanished.clone());
                    bus_watch_name(
                        WatchBus::Connection(&connection),
                        "org.freedesktop.DBus",
                        gio::BusNameWatcherFlags::NONE,
                        move || appeared.set(appeared.get() + 1),
                        move || vanished.set(vanished.get() + 1),
                    )
                };
                run_until(&context, Duration::from_secs(5), &|| appeared.get() > 0);
                assert_eq!((appeared.get(), vanished.get()), (1, 0));

                daemon.kill().unwrap();
                daemon.wait().unwrap();
                run_until(&context, Duration::from_secs(5), &|| vanished.get() > 0);
                assert_eq!((appeared.get(), vanished.get()), (1, 1));
                watch.unwatch();
            })
            .unwrap();
    }
}

#[cfg(test)]
mod brightness_row_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn run_until(done: &dyn Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            if Instant::now() > deadline {
                return false;
            }
            if !glib::MainContext::default().iteration(false) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        true
    }

    /// #2247: the system bus is unreachable. The row hides without a
    /// backlight; with one it shows and follows it.
    // gtk::init() takes the default main context for good, so in the plain
    // suite this returns before it. ci.yml runs it alone under xvfb with
    // TUNA_BRIGHTNESS_ROW_TEST set; a missing display then fails it.
    #[test]
    fn without_a_system_bus_the_brightness_row_shows_only_with_a_backlight() {
        if std::env::var_os("TUNA_BRIGHTNESS_ROW_TEST").is_none() {
            eprintln!("brightness row test: TUNA_BRIGHTNESS_ROW_TEST is not set, skipped");
            return;
        }
        gtk::init().expect("actual GTK display required");
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("backlight");
        std::fs::create_dir(&root).unwrap();
        std::env::set_var("TUNA_BACKLIGHT_ROOT", &root);
        std::env::remove_var("TUNA_BACKLIGHT_TEST_CONNECTORS");
        std::env::set_var(
            "DBUS_SYSTEM_BUS_ADDRESS",
            format!("unix:path={}", temp.path().join("no-bus").display()),
        );

        // The bus attempt ends in `bus_get`'s own `Err`. Before that the row
        // is put in the wrong state, so only that arm can correct it.
        let connect = |expect_visible: bool| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
            row.append(&scale);
            let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
            column.append(&row);
            let controller = crate::brightness_service::start(Rc::new(Vec::new), 0.3);
            assert!(row.is_visible());
            connect_system_bus(&row, &scale, &controller, |_| {
                panic!("the test needs an unreachable system bus")
            });
            assert!(!row.is_visible(), "the row shows before the bus answers");
            row.set_visible(!expect_visible);
            assert!(
                run_until(&|| row.is_visible() == expect_visible),
                "without a system bus the row's visibility stayed {}",
                !expect_visible
            );
            let window = gtk::Window::builder().child(&column).build();
            window.present();
            assert!(run_until(&|| column.is_mapped()), "window never mapped");
            assert_eq!(row.is_visible(), expect_visible, "after opening");
            (window, scale)
        };

        let (window, _) = connect(false);
        window.destroy();

        let device = root.join("tuna-bl");
        std::fs::create_dir(&device).unwrap();
        std::fs::write(device.join("type"), "platform\n").unwrap();
        std::fs::write(device.join("max_brightness"), "1000\n").unwrap();
        std::fs::write(device.join("brightness"), "500\n").unwrap();
        let (window, scale) = connect(true);
        assert_eq!(scale.value(), logic::brightness_percent(500, 1000));
        let follows = |level: f64| {
            assert!(
                run_until(&|| scale.value() == level),
                "the slider stayed at {} instead of following to {level}",
                scale.value()
            );
        };
        std::fs::write(device.join("brightness"), "800\n").unwrap();
        follows(logic::brightness_percent(800, 1000));
        // Writes need logind: moving the slider changes nothing, and it
        // returns to the backlight's level.
        scale.set_value(10.0);
        follows(logic::brightness_percent(800, 1000));
        let level = std::fs::read_to_string(device.join("brightness")).unwrap();
        assert_eq!(level, "800\n");
        window.destroy();
    }
}
