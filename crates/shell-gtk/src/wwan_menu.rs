//! The Mobile Network tile and its menu, over the model in [`crate::wwan`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;

use crate::services::Tile;
use crate::wwan::*;

/// The WWAN tile's menu and the state behind it.
pub struct WwanMenu {
    list: gtk::Box,
    tile: RefCell<Option<Tile>>,
    conn: RefCell<Option<gio::DBusConnection>>,
    devices: RefCell<Vec<WwanDevice>>,
    enabled: Cell<bool>,
    pending: Cell<bool>,
    /// Bumped on every reload, so a slower earlier one cannot win.
    generation: Cell<u64>,
}

impl WwanMenu {
    /// The menu's rows go into `list`.
    pub fn new(list: gtk::Box) -> Rc<Self> {
        Rc::new(Self {
            list,
            tile: RefCell::default(),
            conn: RefCell::default(),
            devices: RefCell::default(),
            enabled: Cell::new(false),
            pending: Cell::new(false),
            generation: Cell::new(0),
        })
    }

    /// The toggle that follows the modems; a click flips
    /// NetworkManager's `WwanEnabled`, which enables every modem (and
    /// disabling it powers them down).
    pub fn set_tile(self: &Rc<Self>, tile: Tile) {
        let this = Rc::downgrade(self);
        tile.on_user_toggle(move |on| {
            let Some(menu) = this.upgrade() else { return };
            let Some(conn) = menu.conn.borrow().clone() else {
                return;
            };
            conn.call(
                Some(NM),
                NM_PATH,
                PROPS,
                "Set",
                Some(&(NM, "WwanEnabled", on.to_variant()).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                5000,
                None::<&gio::Cancellable>,
                |_| {},
            );
            // The tile shows NetworkManager's state, not the click.
            menu.sync_tile();
        });
        *self.tile.borrow_mut() = Some(tile);
        self.sync_tile();
    }

    /// `WwanEnabled`, as the tile shows it.
    pub fn set_enabled(self: &Rc<Self>, on: bool) {
        self.enabled.set(on);
        self.sync_tile();
    }

    /// NetworkManager on `conn`: read it now and on every change.
    pub fn attach(self: &Rc<Self>, conn: &gio::DBusConnection) {
        if self.conn.replace(Some(conn.clone())).is_none() {
            for (iface, member) in [
                (PROPS, "PropertiesChanged"),
                (NM, "DeviceAdded"),
                (NM, "DeviceRemoved"),
            ] {
                let weak = Rc::downgrade(self);
                let sub = conn.subscribe_to_signal(
                    Some(NM),
                    Some(iface),
                    Some(member),
                    None,
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |_| {
                        if let Some(menu) = weak.upgrade() {
                            menu.schedule_reload();
                        }
                    },
                );
                // The subscriptions live as long as the shell.
                std::mem::forget(sub);
            }
            // ModemManager coming or going re-enriches the rows.
            let weak = Rc::downgrade(self);
            crate::services::watch_name(conn, MM, move |_| {
                if let Some(menu) = weak.upgrade() {
                    menu.schedule_reload();
                }
            });
        }
        self.schedule_reload();
    }

    /// NetworkManager went away: no modems.
    pub fn detach(self: &Rc<Self>) {
        self.generation.set(self.generation.get() + 1);
        self.devices.borrow_mut().clear();
        self.render();
    }

    /// Re-read the modems now (the menu calls this when it opens, so
    /// a freshly appeared modem lists without waiting for a signal).
    pub fn refresh(self: &Rc<Self>) {
        self.schedule_reload();
    }

    fn schedule_reload(self: &Rc<Self>) {
        if self.pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
            if let Some(menu) = weak.upgrade() {
                menu.pending.set(false);
                menu.reload();
            }
        });
    }

    /// Read the modem devices and their ModemManager modems, then
    /// rebuild.
    fn reload(self: &Rc<Self>) {
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let weak = Rc::downgrade(self);
        let conn2 = conn.clone();
        conn.call(
            Some(NM),
            NM_PATH,
            NM,
            "GetDevices",
            None,
            glib::VariantTy::new("(ao)").ok(),
            gio::DBusCallFlags::NONE,
            5000,
            None::<&gio::Cancellable>,
            move |reply| {
                let paths: Vec<String> = reply
                    .ok()
                    .and_then(|v| v.child_value(0).get::<Vec<glib::variant::ObjectPath>>())
                    .map(|p| p.into_iter().map(|p| p.as_str().to_owned()).collect())
                    .unwrap_or_default();
                let found: Rc<RefCell<Vec<WwanDevice>>> = Rc::default();
                let done = Countdown::new(paths.len() + 1, {
                    let (weak, found) = (weak.clone(), found.clone());
                    move || {
                        let Some(menu) = weak.upgrade() else { return };
                        if menu.generation.get() != generation {
                            return;
                        }
                        let mut devices = found.take();
                        devices.sort_by(|a, b| a.path.cmp(&b.path));
                        *menu.devices.borrow_mut() = devices;
                        menu.render();
                    }
                });
                for path in paths {
                    read_device(&conn2, path, found.clone(), done.clone());
                }
                done.tick();
            },
        );
    }

    fn render(self: &Rc<Self>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        for dev in self.devices.borrow().clone() {
            self.list.append(&self.row(&dev));
        }
        self.sync_tile();
    }

    /// One modem row: its signal icon, operator (or state) and SIM/APN
    /// line. A click opens Mobile Network Settings, where the PIN,
    /// APN and roaming controls live.
    fn row(self: &Rc<Self>, dev: &WwanDevice) -> gtk::Button {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        line.append(&gtk::Image::from_icon_name(dev.icon()));
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let name = if dev.operator.is_empty() {
            dev.interface.clone()
        } else {
            dev.operator.clone()
        };
        let label = gtk::Label::new(Some(&name));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.append(&label);
        let mut detail = dev.subtitle();
        if let Some(apn) = dev.apn.as_ref().filter(|a| !a.is_empty()) {
            detail = format!("{detail} — APN {apn}");
        }
        let subtitle = gtk::Label::new(Some(&detail));
        subtitle.set_xalign(0.0);
        subtitle.add_css_class("device-subtitle");
        text.append(&subtitle);
        line.append(&text);
        let button = gtk::Button::builder().child(&line).build();
        button.add_css_class("qs-menu-item");
        button.add_css_class("nm-wwan-item");
        button.update_property(&[gtk::accessible::Property::Label(&format!(
            "{name}, {detail}"
        ))]);
        button.connect_clicked(|_| {
            crate::open_settings_panel("wwan");
        });
        button
    }

    fn sync_tile(&self) {
        let Some(tile) = self.tile.borrow().clone() else {
            return;
        };
        let t = wwan_toggle(&self.devices.borrow(), self.enabled.get());
        tile.present(t.visible);
        tile.show_state(t.checked, t.subtitle.as_deref());
        tile.icon.set_icon_name(Some(t.icon));
    }
}

/// Read one device; a modem one joins `found` with its ModemManager
/// modem and active APN.
fn read_device(
    conn: &gio::DBusConnection,
    path: String,
    found: Rc<RefCell<Vec<WwanDevice>>>,
    done: Rc<Countdown>,
) {
    let conn2 = conn.clone();
    get_all(conn, NM, &path.clone(), DEVICE, move |props| {
        let Some(props) = props else {
            done.tick();
            return;
        };
        let u = |k: &str| {
            props
                .lookup_value(k, None)
                .and_then(|v| v.get::<u32>())
                .unwrap_or(0)
        };
        if u("DeviceType") != NM_DEVICE_MODEM {
            done.tick();
            return;
        }
        // The MM modem path is the base `Device.Udi` string, not a
        // `Device.Modem` object path (that interface has no `Modem`).
        let udi = props
            .lookup_value("Udi", None)
            .and_then(|v| v.get::<String>())
            .unwrap_or_default();
        let modem = modem_path_from_udi(&udi);
        let device = Rc::new(RefCell::new(WwanDevice {
            path,
            interface: props
                .lookup_value("Interface", None)
                .and_then(|v| v.get::<String>())
                .unwrap_or_default(),
            state: u("State"),
            modem: modem.clone(),
            ..WwanDevice::default()
        }));
        let finish = Countdown::new(4, {
            let device = device.clone();
            move || {
                let mut dev = device.take();
                dev.apn = combine_apn(dev.apn.take(), dev.nm_apn.take());
                found.borrow_mut().push(dev);
                done.tick();
            }
        });
        // The modem's live state: base `Modem` first, then `Modem3gpp`
        // for the operator name (one tick for the chain).
        match modem {
            Some(modem) => {
                let (device2, finish2) = (device.clone(), finish.clone());
                let conn3 = conn2.clone();
                let modem2 = modem.clone();
                get_all(&conn2, MM, &modem, MM_MODEM_IFACE, move |props| {
                    if let Some(props) = props {
                        let (state, quality, lock) = parse_mm_modem(&props);
                        let mut dev = device2.borrow_mut();
                        dev.modem_state = state;
                        dev.quality = quality;
                        dev.sim_lock = lock;
                    }
                    let (device2, finish2) = (device2.clone(), finish2.clone());
                    get_all(&conn3, MM, &modem2, MM_MODEM_3GPP_IFACE, move |props| {
                        if let Some(props) = props {
                            device2.borrow_mut().operator = operator_from_3gpp(&props);
                        }
                        finish2.tick();
                    });
                });
            }
            None => finish.tick(),
        }
        // `Device.Modem` identity and APN fallback (real properties;
        // an invented `Modem` path here would be ignored).
        {
            let (device_nm, finish_nm) = (device.clone(), finish.clone());
            let nm_path = device.borrow().path.clone();
            get_all(&conn2, NM, &nm_path, NM_MODEM, move |props| {
                if let Some(props) = props {
                    let nm = parse_nm_modem(&props);
                    let mut dev = device_nm.borrow_mut();
                    dev.device_id = nm.device_id;
                    dev.operator_code = nm.operator_code;
                    dev.modem_caps = nm.modem_caps;
                    dev.current_caps = nm.current_caps;
                    dev.nm_apn = nm.apn;
                }
                finish_nm.tick();
            });
        }
        // The active connection's APN, when there is one.
        match object_path(&props, "ActiveConnection") {
            Some(active) => {
                let (device, finish) = (device.clone(), finish.clone());
                let conn4 = conn2.clone();
                get_all(
                    &conn2,
                    NM,
                    &active.clone(),
                    "org.freedesktop.NetworkManager.Connection.Active",
                    move |props| {
                        let profile = props.as_ref().and_then(|p| object_path(p, "Connection"));
                        match profile {
                            Some(profile) => conn4.call(
                                Some(NM),
                                &profile,
                                CONNECTION,
                                "GetSettings",
                                None,
                                glib::VariantTy::new("(a{sa{sv}})").ok(),
                                gio::DBusCallFlags::NONE,
                                5000,
                                None::<&gio::Cancellable>,
                                move |reply| {
                                    if let Ok(v) = reply {
                                        let sections = v.child_value(0).iter().filter_map(|e| {
                                            let name = e.child_value(0).str()?.to_owned();
                                            let dict =
                                                glib::VariantDict::new(Some(&e.child_value(1)));
                                            Some((name, dict))
                                        });
                                        // `gsm_apn` borrows the names; collect first.
                                        let owned: Vec<(String, glib::VariantDict)> =
                                            sections.collect();
                                        let refs =
                                            owned.iter().map(|(n, d)| (n.as_str(), d.clone()));
                                        device.borrow_mut().apn = gsm_apn(refs);
                                    }
                                    finish.tick();
                                },
                            ),
                            None => finish.tick(),
                        }
                    },
                );
            }
            None => finish.tick(),
        }
        finish.tick();
    });
}

/// Runs its closure once `n` ticks have come in.
struct Countdown {
    left: Cell<usize>,
    then: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl Countdown {
    fn new(n: usize, then: impl FnOnce() + 'static) -> Rc<Self> {
        Rc::new(Self {
            left: Cell::new(n),
            then: RefCell::new(Some(Box::new(then))),
        })
    }

    fn tick(&self) {
        let left = self.left.get().saturating_sub(1);
        self.left.set(left);
        if left == 0 {
            if let Some(then) = self.then.borrow_mut().take() {
                then();
            }
        }
    }
}

/// `org.freedesktop.DBus.Properties.GetAll` as a dict, or `None`.
fn get_all(
    conn: &gio::DBusConnection,
    name: &str,
    path: &str,
    iface: &str,
    done: impl FnOnce(Option<glib::VariantDict>) + 'static,
) {
    conn.call(
        Some(name),
        path,
        PROPS,
        "GetAll",
        Some(&(iface,).to_variant()),
        glib::VariantTy::new("(a{sv})").ok(),
        gio::DBusCallFlags::NONE,
        5000,
        None::<&gio::Cancellable>,
        move |reply| {
            done(
                reply
                    .ok()
                    .map(|v| glib::VariantDict::new(Some(&v.child_value(0)))),
            )
        },
    );
}

/// An object-path property, `None` for "/" or absent.
fn object_path(props: &glib::VariantDict, key: &str) -> Option<String> {
    props
        .lookup_value(key, None)
        .and_then(|v| v.get::<glib::variant::ObjectPath>())
        .map(|p| p.as_str().to_owned())
        .filter(|p| p != "/")
}
