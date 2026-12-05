//! GSConnect's shell half as a Tuna extension (docs/extension-ports.md).
//!
//! GSConnect's daemon (`org.gnome.Shell.Extensions.GSConnect`, a
//! GApplication from gsconnect, GPL-2.0-or-later) keeps running on its
//! own; this replaces the GNOME Shell side: a Quick Settings toggle bound
//! to the daemon's `enabled` key, and a menu with each connected
//! device's battery and its Ring, Ping, Browse Files and Share actions.
//! The behaviour follows gsconnect's `shell/` code (GPL-2.0-or-later);
//! nothing of it is copied.
//!
//! This module is the daemon's D-Bus API and the pure mapping from its
//! state to the toggle the shell draws; `src/bin/gsconnect.rs` runs it.

use std::collections::BTreeMap;
use std::path::Path;

use gio::prelude::*;
use tuna_extension::limits::MAX_MENU_ITEMS;
use tuna_extension::protocol::{MenuItem, Request};

pub const BUS_NAME: &str = "org.gnome.Shell.Extensions.GSConnect";
pub const OBJECT_PATH: &str = "/org/gnome/Shell/Extensions/GSConnect";
pub const DEVICE_IFACE: &str = "org.gnome.Shell.Extensions.GSConnect.Device";
pub const SCHEMA: &str = "org.gnome.Shell.Extensions.GSConnect";
pub const PREFERENCES_DESKTOP: &str = "org.gnome.Shell.Extensions.GSConnect.Preferences.desktop";
/// The toggle's icon, as the GNOME extension shows it.
pub const ICON: &str = "org.gnome.Shell.Extensions.GSConnect-symbolic";
/// When GSConnect's own icon is not installed.
pub const FALLBACK_ICON: &str = "phone-symbolic";
pub const TOGGLE_KEY: &str = "gsconnect";
pub const SETTINGS_ITEM: &str = "settings";

/// The device actions offered in the menu, in order: GAction name and
/// row label.
pub const ACTIONS: [(&str, &str); 4] = [
    ("ring", "Ring"),
    ("ping", "Ping"),
    ("mount", "Browse Files"),
    ("share", "Share"),
];

/// A device's `battery` action state, `(bsii)`: charging, icon name,
/// level (-1 when unknown) and time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Battery {
    pub charging: bool,
    pub level: i32,
}

impl Battery {
    pub fn from_state(state: &glib::Variant) -> Option<Self> {
        let (charging, _icon, level, _time) = state.get::<(bool, String, i32, i32)>()?;
        Some(Self { charging, level })
    }
}

/// One GAction a device exports (`org.gtk.Actions.DescribeAll`).
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub enabled: bool,
    /// The parameter type, empty for none.
    pub param: String,
    pub state: Option<glib::Variant>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub path: String,
    pub name: String,
    pub connected: bool,
    pub paired: bool,
    pub actions: BTreeMap<String, Action>,
}

impl Device {
    pub fn battery(&self) -> Option<Battery> {
        self.actions
            .get("battery")
            .and_then(|a| a.state.as_ref())
            .and_then(Battery::from_state)
    }

    /// The parameters to activate `action` with, `None` when the menu
    /// cannot offer it (absent, disabled, or a parameter we cannot
    /// supply).
    pub fn params(&self, action: &str) -> Option<Vec<glib::Variant>> {
        let a = self.actions.get(action).filter(|a| a.enabled)?;
        match a.param.as_str() {
            "" => Some(Vec::new()),
            "s" => Some(vec!["".to_variant()]),
            _ => None,
        }
    }
}

/// Devices from `GetManagedObjects`' reply, `(a{oa{sa{sv}}})`, without
/// their actions (see [`parse_actions`]).
pub fn parse_devices(reply: &glib::Variant) -> Vec<Device> {
    let Some(objects) = reply.try_child_value(0).and_then(|v| {
        v.get::<BTreeMap<glib::variant::ObjectPath, BTreeMap<String, glib::VariantDict>>>()
    }) else {
        return Vec::new();
    };
    objects
        .into_iter()
        .filter_map(|(path, ifaces)| {
            let props = ifaces.get(DEVICE_IFACE)?;
            let b = |k: &str| props.lookup::<bool>(k).ok().flatten().unwrap_or(false);
            Some(Device {
                path: path.as_str().to_owned(),
                name: props
                    .lookup::<String>("Name")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                connected: b("Connected"),
                paired: b("Paired"),
                actions: BTreeMap::new(),
            })
        })
        .collect()
}

/// A device's actions from `DescribeAll`'s reply, `(a{s(bgav)})`.
pub fn parse_actions(reply: &glib::Variant) -> BTreeMap<String, Action> {
    let mut out = BTreeMap::new();
    let Some(map) = reply.try_child_value(0) else {
        return out;
    };
    for entry in map.iter() {
        let (Some(name), Some(desc)) = (entry.try_child_value(0), entry.try_child_value(1)) else {
            continue;
        };
        let (Some(name), Some(enabled), Some(param), Some(states)) = (
            name.str().map(str::to_owned),
            desc.try_child_value(0).and_then(|v| v.get::<bool>()),
            desc.try_child_value(1)
                .and_then(|v| v.str().map(str::to_owned)),
            desc.try_child_value(2),
        ) else {
            continue;
        };
        let state = states.try_child_value(0).and_then(|v| v.as_variant());
        out.insert(
            name,
            Action {
                enabled,
                param,
                state,
            },
        );
    }
    out
}

/// The devices the menu shows: paired and connected, by name.
pub fn shown(devices: &[Device]) -> Vec<&Device> {
    let mut list: Vec<&Device> = devices.iter().filter(|d| d.paired && d.connected).collect();
    list.sort_by(|a, b| a.name.cmp(&b.name).then(a.path.cmp(&b.path)));
    list
}

/// The toggle's subtitle: the device's name with one connected, "N
/// Connected" with several, nothing with none.
pub fn subtitle(devices: &[Device]) -> String {
    let shown = shown(devices);
    match shown.as_slice() {
        [] => String::new(),
        [one] => one.name.clone(),
        many => format!("{} Connected", many.len()),
    }
}

/// A header row's text: name, then battery as GNOME's device menu
/// shows it.
pub fn header(device: &Device) -> String {
    match device.battery() {
        Some(b) if b.level >= 0 && b.charging => {
            format!("{} · {}% (charging)", device.name, b.level)
        }
        Some(b) if b.level >= 0 => format!("{} · {}%", device.name, b.level),
        _ => device.name.clone(),
    }
}

/// Menu item id for `action` on the `index`-th shown device.
pub fn item_id(index: usize, action: &str) -> String {
    format!("dev{index}:{action}")
}

/// The device and action a menu item id names.
pub fn parse_item_id(id: &str) -> Option<(usize, &str)> {
    let (dev, action) = id.strip_prefix("dev")?.split_once(':')?;
    Some((dev.parse().ok()?, action))
}

/// Trim to the shell's limits: names longer than the text limit are cut.
fn bounded(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > tuna_extension::limits::MAX_TEXT {
            break;
        }
        out.push(c);
    }
    out
}

/// The toggle for the daemon's `enabled` key and its devices.
pub fn toggle(enabled: bool, devices: &[Device], icon: &str) -> Request {
    let mut items = Vec::new();
    // Room for the trailing separator and Mobile Settings.
    let budget = MAX_MENU_ITEMS - 2;
    if enabled {
        for (index, device) in shown(devices).into_iter().enumerate() {
            let rows: Vec<MenuItem> = ACTIONS
                .iter()
                .filter(|(action, _)| device.params(action).is_some())
                .map(|(action, label)| MenuItem::action(&item_id(index, action), label))
                .collect();
            if items.len() + 1 + rows.len() > budget {
                break;
            }
            items.push(MenuItem::header(&bounded(&header(device))));
            items.extend(rows);
        }
        if !items.is_empty() {
            items.push(MenuItem::separator());
        }
    }
    items.push(MenuItem::action(SETTINGS_ITEM, "Mobile Settings…"));
    Request::SetToggle {
        key: TOGGLE_KEY.into(),
        title: "GSConnect".into(),
        subtitle: if enabled {
            bounded(&subtitle(devices))
        } else {
            String::new()
        },
        icon: icon.into(),
        active: enabled,
        menu_title: "GSConnect".into(),
        items,
    }
}

/// GSConnect's icon when a theme in `data_dirs` has it, else the
/// fallback (the extension cannot ask GTK, so it looks for the file).
pub fn pick_icon(data_dirs: &[&Path]) -> &'static str {
    let found = data_dirs.iter().any(|dir| {
        let Ok(themes) = std::fs::read_dir(dir.join("icons")) else {
            return false;
        };
        themes.flatten().any(|theme| {
            let Ok(sizes) = std::fs::read_dir(theme.path()) else {
                return false;
            };
            sizes.flatten().any(|size| {
                ["svg", "png"].iter().any(|ext| {
                    size.path()
                        .join("apps")
                        .join(format!("{ICON}.{ext}"))
                        .exists()
                })
            })
        })
    });
    if found {
        ICON
    } else {
        FALLBACK_ICON
    }
}

// --- The daemon over D-Bus ---------------------------------------------

const TIMEOUT_MS: i32 = 3000;

fn call(
    bus: &gio::DBusConnection,
    path: &str,
    iface: &str,
    method: &str,
    args: Option<glib::Variant>,
    flags: gio::DBusCallFlags,
) -> Result<glib::Variant, glib::Error> {
    bus.call_sync(
        Some(BUS_NAME),
        path,
        iface,
        method,
        args.as_ref(),
        None,
        flags,
        TIMEOUT_MS,
        gio::Cancellable::NONE,
    )
}

/// Whether the daemon runs now or can be D-Bus activated.
pub fn daemon_available(bus: &gio::DBusConnection) -> bool {
    let ask = |method: &str, args: Option<glib::Variant>| {
        bus.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            method,
            args.as_ref(),
            None,
            gio::DBusCallFlags::NONE,
            TIMEOUT_MS,
            gio::Cancellable::NONE,
        )
        .ok()
    };
    let running = ask("NameHasOwner", Some((BUS_NAME,).to_variant()))
        .and_then(|r| r.try_child_value(0))
        .and_then(|v| v.get::<bool>())
        .unwrap_or(false);
    running
        || ask("ListActivatableNames", None)
            .and_then(|r| r.try_child_value(0))
            .and_then(|v| v.get::<Vec<String>>())
            .is_some_and(|names| names.iter().any(|n| n == BUS_NAME))
}

/// The daemon's devices with their actions; empty when it is not
/// running (never starts it).
pub fn fetch_devices(bus: &gio::DBusConnection) -> Vec<Device> {
    let Ok(reply) = call(
        bus,
        OBJECT_PATH,
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        None,
        gio::DBusCallFlags::NO_AUTO_START,
    ) else {
        return Vec::new();
    };
    let mut devices = parse_devices(&reply);
    for device in &mut devices {
        if !(device.paired && device.connected) {
            continue;
        }
        if let Ok(reply) = call(
            bus,
            &device.path,
            "org.gtk.Actions",
            "DescribeAll",
            None,
            gio::DBusCallFlags::NO_AUTO_START,
        ) {
            device.actions = parse_actions(&reply);
        }
    }
    devices
}

/// `org.gtk.Actions.Activate(name, params, {})` on `path`.
pub fn activate_action(
    bus: &gio::DBusConnection,
    path: &str,
    action: &str,
    params: Vec<glib::Variant>,
) -> Result<(), glib::Error> {
    let params: Vec<glib::Variant> = params.into_iter().map(|p| p.to_variant()).collect();
    let args = glib::Variant::tuple_from_iter([
        action.to_variant(),
        glib::Variant::array_from_iter_with_type(glib::VariantTy::VARIANT, params),
        glib::VariantDict::new(None).end(),
    ]);
    call(
        bus,
        path,
        "org.gtk.Actions",
        "Activate",
        Some(args),
        gio::DBusCallFlags::NO_AUTO_START,
    )
    .map(|_| ())
}

/// Start the daemon (`org.freedesktop.Application.Activate`), D-Bus
/// activating it when needed.
pub fn start_daemon(bus: &gio::DBusConnection) -> Result<(), glib::Error> {
    let args = (glib::VariantDict::new(None).end(),).to_variant();
    call(
        bus,
        OBJECT_PATH,
        "org.freedesktop.Application",
        "Activate",
        Some(args),
        gio::DBusCallFlags::NONE,
    )
    .map(|_| ())
}

/// An application action (`quit`, `preferences`) on the daemon.
pub fn app_action(bus: &gio::DBusConnection, action: &str) -> Result<(), glib::Error> {
    let args = glib::Variant::tuple_from_iter([
        action.to_variant(),
        glib::Variant::array_from_iter_with_type(
            glib::VariantTy::VARIANT,
            Vec::<glib::Variant>::new(),
        ),
        glib::VariantDict::new(None).end(),
    ]);
    call(
        bus,
        OBJECT_PATH,
        "org.freedesktop.Application",
        "ActivateAction",
        Some(args),
        gio::DBusCallFlags::NO_AUTO_START,
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests;
