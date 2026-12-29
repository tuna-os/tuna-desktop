//! Valent's Quick Settings tile (docs/extension-ports.md, "Valent").
//!
//! [Valent](https://github.com/andyholmes/valent) (GPL-3.0-or-later) is
//! Andy Holmes's GTK 4 KDE Connect implementation, successor to
//! GSConnect. Its own GNOME Shell extension (`valent@andyholmes.ca`)
//! talks to the application only through its public D-Bus surface, and
//! so does this port:
//!
//! - the application at its object path: `org.tunaos.valent` at
//!   `/org/tunaos/valent` for Tuna's build (tuna-os/valent, from
//!   FlatPark), `ca.andyholmes.Valent` at `/ca/andyholmes/Valent` for
//!   upstream's (its own nightly Flatpak); see [`App`]
//!   (`org.freedesktop.Application`: `Activate` starts it,
//!   `ActivateAction("quit")` stops it, `ActivateAction("window", <id>)`
//!   opens the main window (`"main"`) or a device's page,
//!   `share-dialog` and `messages-window` open those windows);
//! - an `org.freedesktop.DBus.ObjectManager` there exporting each device
//!   at `<object path>/Device/<id>` with
//!   `ca.andyholmes.Valent.Device` (`IconName`, `Id`, `Name`, `State`: 1
//!   connected, 2 paired) and the device's `org.gtk.Actions`
//!   (`battery.state` `a{sv}`, `findmyphone.ring`, `clipboard.push`,
//!   `sftp.browse`, `ping.ping`, `sms.sync`, ...).
//!
//! The tile follows GSConnect's and Valent's own shell tile: "Valent",
//! with the connected device's name, "N Connected", "Disconnected" or
//! "Off" beneath; clicking it starts or stops the service; its menu lists
//! each paired device with its icon, battery and connection, then the
//! connected devices' actions, then Pair New Device and Valent Settings.
//! The behaviour follows gnome-shell-extension-valent's `status.js`
//! (GPL-3.0-or-later); nothing of it is copied.

use std::collections::BTreeMap;

use gio::prelude::*;
use tuna_extension::limits::{valid_icon_name, MAX_MENU_ITEMS};
use tuna_extension::protocol::{MenuItem, Request};

pub const SCHEMA: &str = "org.tuna.extensions.valent";
/// GSConnect's setting of the same name, off by default as there.
pub const SHOW_INDICATORS: &str = "show-indicators";
/// Indicators beside the tile, within the broker's contributions.
pub const MAX_INDICATORS: usize = 5;

/// A Valent build. Both serve the same D-Bus API (the device interface
/// keeps upstream's name); the bus name, object path, desktop file and
/// icon follow the app id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct App {
    pub bus_name: &'static str,
    pub object_path: &'static str,
    /// The desktop file its Flatpak exports.
    pub desktop_file: &'static str,
    /// Its symbolic icon, from its Flatpak.
    pub icon: &'static str,
}

/// Tuna's build (tuna-os/valent), as Ohio preinstalls it from FlatPark.
pub const TUNA: App = App {
    bus_name: "org.tunaos.valent",
    object_path: "/org/tunaos/valent",
    desktop_file: "org.tunaos.valent.desktop",
    icon: "org.tunaos.valent-symbolic",
};

/// Upstream's build (its nightly Flatpak, `ca.andyholmes.Valent`).
pub const UPSTREAM: App = App {
    bus_name: "ca.andyholmes.Valent",
    object_path: "/ca/andyholmes/Valent",
    desktop_file: "ca.andyholmes.Valent.desktop",
    icon: "ca.andyholmes.Valent-symbolic",
};

/// The builds, in the order they are preferred.
pub const APPS: [App; 2] = [TUNA, UPSTREAM];

/// The build to drive: the first running one, else the first installed
/// one, else none (no tile).
pub fn choose(running: impl Fn(&App) -> bool, installed: impl Fn(&App) -> bool) -> Option<App> {
    APPS.iter()
        .find(|app| running(app))
        .or_else(|| APPS.iter().find(|app| installed(app)))
        .copied()
}

pub const DEVICE_IFACE: &str = "ca.andyholmes.Valent.Device";
pub const FALLBACK_ICON: &str = "phone-symbolic";
pub const TOGGLE_KEY: &str = "valent";
pub const PAIR_ITEM: &str = "pair";
pub const SETTINGS_ITEM: &str = "settings";

pub const STATE_CONNECTED: u32 = 1;
pub const STATE_PAIRED: u32 = 2;

/// What a device row's action does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// `org.gtk.Actions.Activate` on the device.
    Device(&'static str),
    /// An application action, needing the device's plugin action.
    App(&'static str),
}

/// The per-device rows, in GSConnect's device-menu order: id suffix,
/// label, icon, the device action that must be present and enabled, and
/// what activating it does.
pub const ACTIONS: [(&str, &str, &str, &str, Target); 6] = [
    (
        "ring",
        "Ring",
        "audio-volume-high-symbolic",
        "findmyphone.ring",
        Target::Device("findmyphone.ring"),
    ),
    (
        "share",
        "Send Files…",
        "document-send-symbolic",
        "share.uris",
        Target::App("share-dialog"),
    ),
    (
        "clipboard",
        "Share Clipboard",
        "edit-paste-symbolic",
        "clipboard.push",
        Target::Device("clipboard.push"),
    ),
    (
        "messages",
        "Messages",
        "mail-unread-symbolic",
        "sms.sync",
        Target::App("messages-window"),
    ),
    (
        "browse",
        "Browse Files",
        "folder-remote-symbolic",
        "sftp.browse",
        Target::Device("sftp.browse"),
    ),
    (
        "ping",
        "Ping",
        "dialog-information-symbolic",
        "ping.ping",
        Target::Device("ping.ping"),
    ),
];

/// A device's `battery.state`.
#[derive(Debug, Clone, PartialEq)]
pub struct Battery {
    pub charging: bool,
    pub percentage: f64,
    pub present: bool,
}

impl Battery {
    pub fn from_state(state: &glib::Variant) -> Option<Self> {
        let dict = glib::VariantDict::new(Some(state));
        let get_b = |k: &str| dict.lookup::<bool>(k).ok().flatten().unwrap_or(false);
        Some(Self {
            charging: get_b("charging"),
            percentage: dict.lookup::<f64>("percentage").ok().flatten()?,
            present: get_b("is-present"),
        })
    }

    /// GNOME's battery level icon, as Valent's shell extension picks it:
    /// the level rounded down to tens, `-charging`, or `-charged` when
    /// full on power.
    pub fn icon_name(&self) -> String {
        let level = (self.percentage.clamp(0.0, 100.0) / 10.0).floor() as u32 * 10;
        if self.charging && level >= 100 {
            "battery-level-100-charged-symbolic".into()
        } else if self.charging {
            format!("battery-level-{level}-charging-symbolic")
        } else {
            format!("battery-level-{level}-symbolic")
        }
    }

    pub fn label(&self) -> String {
        let pct = self.percentage.clamp(0.0, 100.0).round() as u32;
        if self.charging {
            format!("{pct}% (charging)")
        } else {
            format!("{pct}%")
        }
    }
}

/// One GAction a device exports (`org.gtk.Actions.DescribeAll`).
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub enabled: bool,
    pub param: String,
    pub state: Option<glib::Variant>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub path: String,
    pub id: String,
    pub name: String,
    pub icon_name: String,
    pub state: u32,
    pub actions: BTreeMap<String, Action>,
}

impl Device {
    pub fn connected(&self) -> bool {
        self.state & STATE_CONNECTED != 0
    }

    pub fn paired(&self) -> bool {
        self.state & STATE_PAIRED != 0
    }

    pub fn battery(&self) -> Option<Battery> {
        self.actions
            .get("battery.state")
            .filter(|a| a.enabled)
            .and_then(|a| a.state.as_ref())
            .and_then(Battery::from_state)
            .filter(|b| b.present)
    }

    /// Whether the device offers `action` now.
    pub fn has(&self, action: &str) -> bool {
        self.actions.get(action).is_some_and(|a| a.enabled)
    }

    fn icon(&self) -> String {
        if valid_icon_name(&self.icon_name) {
            self.icon_name.clone()
        } else {
            FALLBACK_ICON.into()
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
            let s = |k: &str| props.lookup::<String>(k).ok().flatten().unwrap_or_default();
            Some(Device {
                path: path.as_str().to_owned(),
                id: s("Id"),
                name: s("Name"),
                icon_name: s("IconName"),
                state: props.lookup::<u32>("State").ok().flatten().unwrap_or(0),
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

/// The devices the menu lists: paired ones, connected first, then by name.
pub fn listed(devices: &[Device]) -> Vec<&Device> {
    let mut list: Vec<&Device> = devices.iter().filter(|d| d.paired()).collect();
    list.sort_by(|a, b| {
        b.connected()
            .cmp(&a.connected())
            .then(a.name.cmp(&b.name))
            .then(a.path.cmp(&b.path))
    });
    list
}

/// The tile's subtitle, as Valent's and GSConnect's tiles word it.
pub fn subtitle(active: bool, devices: &[Device]) -> String {
    if !active {
        return "Off".into();
    }
    let connected: Vec<&Device> = listed(devices)
        .into_iter()
        .filter(|d| d.connected())
        .collect();
    match connected.as_slice() {
        [] => "Disconnected".into(),
        [one] => one.name.clone(),
        many => format!("{} Connected", many.len()),
    }
}

/// Menu item id for `action` on the `index`-th listed device.
pub fn item_id(index: usize, action: &str) -> String {
    format!("dev{index}:{action}")
}

/// The device and action a menu item id names.
pub fn parse_item_id(id: &str) -> Option<(usize, &str)> {
    let (dev, action) = id.strip_prefix("dev")?.split_once(':')?;
    Some((dev.parse().ok()?, action))
}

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

/// A device's row: its icon and name, then its battery (icon and level)
/// when connected, or "Disconnected". Activating it opens its page.
pub fn device_row(index: usize, device: &Device) -> MenuItem {
    let row =
        MenuItem::action(&item_id(index, "open"), &bounded(&device.name)).with_icon(&device.icon());
    if !device.connected() {
        return row.with_detail("Disconnected", "");
    }
    match device.battery() {
        Some(b) => row.with_detail(&b.label(), &b.icon_name()),
        None => row.with_detail("Connected", ""),
    }
}

fn action_rows(index: usize, device: &Device) -> Vec<MenuItem> {
    ACTIONS
        .iter()
        .filter(|(_, _, _, needs, _)| device.has(needs))
        .map(|(id, label, icon, _, _)| MenuItem::action(&item_id(index, id), label).with_icon(icon))
        .collect()
}

/// The contribution key of the `n`-th device indicator.
pub fn indicator_key(n: usize) -> String {
    format!("device{n}")
}

/// GSConnect's device indicators: for each connected device a top-bar
/// button with its icon, opening its battery and actions. Row ids are
/// the tile's, so [`command`] serves both.
pub fn indicators(devices: &[Device]) -> Vec<Request> {
    listed(devices)
        .into_iter()
        .enumerate()
        .filter(|(_, d)| d.connected())
        .take(MAX_INDICATORS)
        .enumerate()
        .map(|(n, (index, device))| {
            let mut items = vec![device_row(index, device)];
            items.extend(action_rows(index, device));
            Request::SetPanelMenu {
                key: indicator_key(n),
                icon: device.icon(),
                label: String::new(),
                tooltip: bounded(&device.name),
                items,
                placement: None,
                tone: Default::default(),
            }
        })
        .collect()
}

/// The tile for the service (`active`: Valent owns its bus name) and its
/// devices.
pub fn toggle(active: bool, devices: &[Device], icon: &str) -> Request {
    let mut items = Vec::new();
    // Room for the separator and the two footer rows.
    let budget = MAX_MENU_ITEMS - 3;
    if active {
        let listed = listed(devices);
        if listed.is_empty() {
            items.push(MenuItem::header("No available or connected devices"));
        }
        for (index, device) in listed.into_iter().enumerate() {
            let mut rows = vec![device_row(index, device)];
            if device.connected() {
                rows.extend(action_rows(index, device));
            }
            if items.len() + rows.len() > budget {
                break;
            }
            items.extend(rows);
        }
    } else {
        items.push(MenuItem::header("Turn on to connect to devices"));
    }
    items.push(MenuItem::separator());
    items.push(MenuItem::action(PAIR_ITEM, "Pair New Device…").with_icon("list-add-symbolic"));
    items.push(
        MenuItem::action(SETTINGS_ITEM, "Valent Settings").with_icon("emblem-system-symbolic"),
    );
    Request::SetToggle {
        key: TOGGLE_KEY.into(),
        title: "Valent".into(),
        subtitle: bounded(&subtitle(active, devices)),
        icon: icon.into(),
        active,
        menu_title: "Devices".into(),
        items,
        tone: Default::default(),
    }
}

/// What a menu row asks of Valent.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// `org.gtk.Actions.Activate(name, [], {})` on a device path.
    Device { path: String, action: &'static str },
    /// `ActivateAction(name, [param])` on the application.
    App {
        action: &'static str,
        param: Option<String>,
    },
}

/// The command for menu row `item`, given the devices the menu showed.
pub fn command(devices: &[Device], item: &str) -> Option<Command> {
    if item == SETTINGS_ITEM {
        // tuna-os/valent's app.preferences; stock Valent has none, so
        // `run_with_fallback` opens the main window instead.
        return Some(Command::App {
            action: "preferences",
            param: None,
        });
    }
    if item == PAIR_ITEM {
        // Pairing lives in the main window.
        return Some(Command::App {
            action: "window",
            param: Some("main".into()),
        });
    }
    let (index, action) = parse_item_id(item)?;
    let device = *listed(devices).get(index)?;
    if action == "open" {
        return Some(Command::App {
            action: "window",
            param: Some(device.id.clone()),
        });
    }
    let (_, _, _, needs, target) = ACTIONS.iter().find(|(id, ..)| *id == action)?;
    if !device.connected() || !device.has(needs) {
        return None;
    }
    Some(match target {
        Target::Device(name) => Command::Device {
            path: device.path.clone(),
            action: name,
        },
        Target::App(name) => Command::App {
            action: name,
            param: None,
        },
    })
}

// --- Valent over D-Bus --------------------------------------------------

const TIMEOUT_MS: i32 = 3000;

fn call(
    bus: &gio::DBusConnection,
    app: &App,
    path: &str,
    iface: &str,
    method: &str,
    args: Option<glib::Variant>,
    flags: gio::DBusCallFlags,
) -> Result<glib::Variant, glib::Error> {
    bus.call_sync(
        Some(app.bus_name),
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

fn bus_ask(
    bus: &gio::DBusConnection,
    method: &str,
    args: Option<glib::Variant>,
) -> Option<glib::Variant> {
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
}

/// Whether Valent runs now (owns its name): the tile's on state.
pub fn running(bus: &gio::DBusConnection, app: &App) -> bool {
    bus_ask(bus, "NameHasOwner", Some((app.bus_name,).to_variant()))
        .and_then(|r| r.try_child_value(0))
        .and_then(|v| v.get::<bool>())
        .unwrap_or(false)
}

/// Whether Valent is installed: running, D-Bus activatable (its Flatpak
/// exports the service file), or its desktop file is in a data dir
/// (`desktop_installed`, the binary checks the XDG data dirs).
pub fn installed(bus: &gio::DBusConnection, app: &App, desktop_installed: bool) -> bool {
    desktop_installed
        || running(bus, app)
        || bus_ask(bus, "ListActivatableNames", None)
            .and_then(|r| r.try_child_value(0))
            .and_then(|v| v.get::<Vec<String>>())
            .is_some_and(|names| names.iter().any(|n| n == app.bus_name))
}

/// The devices with their actions; empty when Valent is not running
/// (never starts it).
pub fn fetch_devices(bus: &gio::DBusConnection, app: &App) -> Vec<Device> {
    let Ok(reply) = call(
        bus,
        app,
        app.object_path,
        "org.freedesktop.DBus.ObjectManager",
        "GetManagedObjects",
        None,
        gio::DBusCallFlags::NO_AUTO_START,
    ) else {
        return Vec::new();
    };
    let mut devices = parse_devices(&reply);
    for device in &mut devices {
        if !(device.paired() && device.connected()) {
            continue;
        }
        if let Ok(reply) = call(
            bus,
            app,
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

fn activate_args(action: &str, params: Vec<glib::Variant>, with_platform: bool) -> glib::Variant {
    let mut parts = vec![
        action.to_variant(),
        glib::Variant::array_from_iter_with_type(
            glib::VariantTy::VARIANT,
            params.into_iter().map(|p| p.to_variant()),
        ),
    ];
    if with_platform {
        parts.push(glib::VariantDict::new(None).end());
    }
    glib::Variant::tuple_from_iter(parts)
}

/// Carry out a menu command.
pub fn run(bus: &gio::DBusConnection, app: &App, command: &Command) -> Result<(), glib::Error> {
    match command {
        Command::Device { path, action } => call(
            bus,
            app,
            path,
            "org.gtk.Actions",
            "Activate",
            Some(activate_args(action, Vec::new(), true)),
            gio::DBusCallFlags::NO_AUTO_START,
        )
        .map(|_| ()),
        Command::App { action, param } => app_action(bus, app, action, param.as_deref()),
    }
}

/// [`run`], and when Valent lacks `app.preferences` (stock Valent; the
/// tuna-os fork adds it), open its main window, where its preferences are.
pub fn run_with_fallback(
    bus: &gio::DBusConnection,
    app: &App,
    command: &Command,
) -> Result<(), glib::Error> {
    match run(bus, app, command) {
        Err(_)
            if matches!(
                command,
                Command::App {
                    action: "preferences",
                    ..
                }
            ) =>
        {
            app_action(bus, app, "window", Some("main"))
        }
        result => result,
    }
}

/// Start Valent (`org.freedesktop.Application.Activate`), D-Bus
/// activating it.
pub fn start(bus: &gio::DBusConnection, app: &App) -> Result<(), glib::Error> {
    call(
        bus,
        app,
        app.object_path,
        "org.freedesktop.Application",
        "Activate",
        Some(start_args()),
        gio::DBusCallFlags::NONE,
    )
    .map(|_| ())
}

/// `(a{sv})`. A tuple's `to_variant` would box the dictionary as `v`.
fn start_args() -> glib::Variant {
    glib::Variant::tuple_from_iter([glib::VariantDict::new(None).end()])
}

/// An application action (`quit`, `window`, `share-dialog`, ...).
pub fn app_action(
    bus: &gio::DBusConnection,
    app: &App,
    action: &str,
    param: Option<&str>,
) -> Result<(), glib::Error> {
    let params: Vec<glib::Variant> = param.map(|p| vec![p.to_variant()]).unwrap_or_default();
    // A window action may need the service up first (D-Bus activation).
    let flags = if action == "quit" {
        gio::DBusCallFlags::NO_AUTO_START
    } else {
        gio::DBusCallFlags::NONE
    };
    call(
        bus,
        app,
        app.object_path,
        "org.freedesktop.Application",
        "ActivateAction",
        Some(activate_args(action, params, true)),
        flags,
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests;
