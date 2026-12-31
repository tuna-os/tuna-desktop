//! BudsLink Companion (`BudsLink-Companion@maniacx.github.com`,
//! GPL-3.0) as a Tuna extension. Behaviour follows the GNOME extension
//! and Ohio's startup patch; the code is written anew.
//!
//! The BudsLink app (`io.github.maniacx.BudsLink`, a Flatpak on Ohio)
//! talks to the earbuds. This extension:
//!
//! - watches BlueZ (system bus) and holds the BudsLink service
//!   (`HoldService`, renewed every 120 s) only while a connected device
//!   advertises a supported UUID, releasing it otherwise. Only the hold
//!   may D-Bus-activate the app; a release is skipped when nothing was
//!   held, so an absent app is never started by it;
//! - lists the app's devices (`ListDevices`; `Alias`, `Config` and
//!   `State` JSON) and shows one top-bar menu: per device its name, a
//!   round gauge per battery, the two toggle sets as linked buttons, and
//!   the visible options box's slider, check and radio rows, which call
//!   `UiAction`;
//! - removes the menu when no device is listed.
//!
//! Not representable in declarative API v1: custom level colours, hover
//! popups and the system-tray indicator mode; both indicator modes
//! become the one menu. Settings are the upstream schema
//! `org.gnome.shell.extensions.BudsLink-Companion`, read in place
//! (`enable-battery-indicator-text`, `default-selected-path`).
//!
//! BlueZ and the app are read on a worker thread, so the event loop
//! always answers the shell's heartbeat. The worker sleeps until BlueZ, the
//! app (`DeviceAdded`, `DeviceRemoved`, a device's `PropertiesChanged`,
//! its bus name) or a setting says that something changed: a poll would
//! wake an idle machine for earbuds it may never have.

use std::collections::HashMap;
use std::io;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use serde_json::Value;
use tuna_extension::limits::{valid_icon_name, MAX_MENU_ITEMS};
use tuna_extension::protocol::{Event, MenuItem, MenuItemKind, Request};
use tuna_extension::sdk::{Extension, Sender};

pub const ID: &str = "org.tuna.extensions.BudsLink";
pub const SCHEMA: &str = "org.gnome.shell.extensions.BudsLink-Companion";
const KEY: &str = "budslink";
const BUS_NAME: &str = "io.github.maniacx.BudsLink";
const MANAGER_PATH: &str = "/io/github/maniacx/BudsLink";
const MANAGER_IFACE: &str = "io.github.maniacx.BudsLink.DeviceManager";
const DEVICE_IFACE: &str = "io.github.maniacx.BudsLink.Device";
const SERVICE_VERSION: &str = "0.0.1";
const HOLD_ID: &str = "BudsLink-Companion@maniacx.github.com-GnomeExtensions";
const HEARTBEAT: Duration = Duration::from_secs(120);
/// How long signals that come together are gathered.
const SETTLE: Duration = Duration::from_millis(100);
/// A rare re-check, for what no signal reports.
const RECHECK: Duration = Duration::from_secs(300);
const CALL_TIMEOUT_MS: i32 = 2000;
const DEFAULT_ICON: &str = "audio-headphones-symbolic";

/// Bluetooth service UUIDs of the devices BudsLink supports.
pub const SUPPORTED_UUIDS: [&str; 10] = [
    "74ec2172-0bad-4d01-8f77-997b2be0722a", // AirPods
    "96cc203e-5068-46ad-b32d-e316f5e069ba", // Sony v1
    "956c7b26-d49a-4ba8-b03f-b17d393cb6e2", // Sony v2
    "f8620674-a1ed-41ab-a8b9-de9ad655729d", // Samsung
    "aeac4a03-dff5-498f-843a-34487cf133eb", // Nothing
    "25e97ff7-24ce-4c4c-8951-f764a708f7b5", // Maestro
    "00000000-deca-fade-deca-deafdecacaff", // Bose
    "0000fd2d-0000-1000-8000-00805f9b34fb", // Redmi
    "a2129ff3-081b-4c45-8afe-469d9c4842ec", // Sennheiser
    "df21fe2c-2515-4fdb-8886-f12c4d67927c", // GFPS
];

/// One `org.bluez.Device1`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BluezDevice {
    pub connected: bool,
    pub uuids: Vec<String>,
}

/// Hold the service while any connected device is supported.
pub fn should_hold(devices: &[BluezDevice]) -> bool {
    devices.iter().any(|d| {
        d.connected
            && d.uuids
                .iter()
                .any(|u| SUPPORTED_UUIDS.contains(&u.to_ascii_lowercase().as_str()))
    })
}

/// One BudsLink device.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub path: String,
    pub alias: String,
    pub config: Value,
    pub state: Value,
}

fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn int(v: &Value, key: &str) -> i64 {
    v.get(key)
        .and_then(|x| x.as_i64().or_else(|| x.as_bool().map(i64::from)))
        .unwrap_or(0)
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key)
        .and_then(|x| x.as_bool().or_else(|| x.as_i64().map(|n| n != 0)))
        .unwrap_or(false)
}

/// A round battery gauge for each battery the device reports, as
/// upstream's circular widgets.
fn gauges(index: usize, d: &Device, icon_ok: &dyn Fn(&str) -> bool) -> Vec<MenuItem> {
    (1..=3)
        .filter_map(|n| {
            let icon = d
                .config
                .get(format!("battery{n}Icon"))
                .and_then(Value::as_str)?;
            let status = text(&d.state, &format!("battery{n}Status"));
            if status == "disconnected" || status == "not-reported" || status.is_empty() {
                return None;
            }
            let level = int(&d.state, &format!("battery{n}Level")).clamp(0, 100);
            let mark = if status == "charging" { " ⚡" } else { "" };
            let name = ["left", "right", "case"]
                .iter()
                .find(|side| icon.contains(**side))
                .map_or("Battery", |side| match *side {
                    "left" => "Left",
                    "right" => "Right",
                    _ => "Case",
                });
            Some(MenuItem {
                kind: MenuItemKind::Gauge,
                value: level as u8,
                // Without its picture, a side is named under the ring.
                detail: match name {
                    "Battery" => format!("{level}%{mark}"),
                    _ if icon_ok(icon) => format!("{level}%{mark}"),
                    side => format!("{side} {level}%{mark}"),
                },
                icon: if valid_icon_name(icon) && icon_ok(icon) {
                    icon.to_owned()
                } else {
                    String::new()
                },
                ..MenuItem::action(&format!("{index}:battery{n}"), name)
            })
        })
        .collect()
}

/// A row id: `<device index>:<UiAction name>:<value>`.
fn row_id(device: usize, action: &str, value: i64) -> String {
    format!("{device}:{action}:{value}")
}

/// Parse a row id back into its device index, action and value.
pub fn parse_row(id: &str) -> Option<(usize, String, i32)> {
    let mut parts = id.splitn(3, ':');
    let device = parts.next()?.parse().ok()?;
    let action = parts.next()?.to_owned();
    let value = parts.next()?.parse().ok()?;
    let allowed = action == "settingsButtonClicked"
        || action == "toggle1State"
        || action == "toggle2State"
        || (action.starts_with("box")
            && (action.ends_with("RadioButtonState")
                || action.ends_with("SliderValue")
                || action.contains("CheckButton")));
    allowed.then_some((device, action, value))
}

/// The `UiAction` calls for a chosen row. A slider's position arrives
/// with the event and goes between upstream's dragging marks.
pub fn ui_actions(action: &str, chosen: i32, position: Option<u8>) -> Vec<(String, i32)> {
    let Some(slider) = action.strip_suffix("Value") else {
        return vec![(action.to_owned(), chosen)];
    };
    let Some(position) = position else {
        return Vec::new();
    };
    let dragging = format!("{slider}IsDragging");
    vec![
        (dragging.clone(), 1),
        (action.to_owned(), i32::from(position)),
        (dragging, 0),
    ]
}

fn trim(label: String) -> String {
    let mut label: String = label.chars().filter(|c| !c.is_control()).collect();
    if label.len() > 200 {
        let mut end = 200;
        while !label.is_char_boundary(end) {
            end -= 1;
        }
        label.truncate(end);
    }
    label
}

/// The rows for one device.
fn device_rows(index: usize, d: &Device, icon_ok: &dyn Fn(&str) -> bool) -> Vec<MenuItem> {
    let mut rows = Vec::new();
    let alias = if d.alias.is_empty() {
        "Earbuds".to_owned()
    } else {
        d.alias.clone()
    };
    rows.push(MenuItem::header(&trim(alias)));
    rows.extend(gauges(index, d, icon_ok));
    for t in 1..=2 {
        if !flag(&d.state, &format!("toggle{t}Visible")) {
            continue;
        }
        let title = text(&d.config, &format!("toggle{t}Title"));
        if !title.is_empty() {
            rows.push(MenuItem::header(&trim(title)));
        } else if rows.last().is_some_and(|r| r.kind == MenuItemKind::Segment) {
            // Two sets of buttons stay two groups.
            rows.push(MenuItem::separator());
        }
        let current = int(&d.state, &format!("toggle{t}State"));
        for b in 1..=4 {
            let name = text(&d.config, &format!("toggle{t}Button{b}Name"));
            if name.is_empty() {
                continue;
            }
            let icon = text(&d.config, &format!("toggle{t}Button{b}Icon"));
            rows.push(MenuItem {
                kind: MenuItemKind::Segment,
                checked: current == b,
                icon: if valid_icon_name(&icon) && icon_ok(&icon) {
                    icon
                } else {
                    String::new()
                },
                ..MenuItem::action(&row_id(index, &format!("toggle{t}State"), b), &trim(name))
            });
        }
    }
    let boxn = int(&d.state, "optionsBoxVisible");
    if (1..=4).contains(&boxn) {
        let widgets = d
            .config
            .get(format!("optionsBox{boxn}"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for widget in widgets.iter().filter_map(Value::as_str) {
            match widget {
                "check-button" => {
                    let labels = d
                        .config
                        .get(format!("box{boxn}CheckButton"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    for (i, label) in labels.iter().filter_map(Value::as_str).enumerate().take(2) {
                        let action = format!("box{boxn}CheckButton{}State", i + 1);
                        let on = int(&d.state, &action) == 1;
                        rows.push(MenuItem::check(
                            &row_id(index, &action, i64::from(!on)),
                            &trim(label.to_owned()),
                            on,
                        ));
                    }
                }
                "radio-button" => {
                    let title = text(&d.config, &format!("box{boxn}RadioTitle"));
                    if !title.is_empty() {
                        rows.push(MenuItem::header(&trim(title)));
                    }
                    let action = format!("box{boxn}RadioButtonState");
                    let current = int(&d.state, &action);
                    let labels = d
                        .config
                        .get(format!("box{boxn}RadioButton"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    for (i, label) in labels.iter().filter_map(Value::as_str).enumerate().take(4) {
                        let value = i as i64 + 1;
                        rows.push(MenuItem {
                            kind: MenuItemKind::Radio,
                            checked: current == value,
                            ..MenuItem::action(
                                &row_id(index, &action, value),
                                &trim(label.to_owned()),
                            )
                        });
                    }
                }
                "slider" => {
                    let title = trim(text(&d.config, &format!("box{boxn}SliderTitle")));
                    if !title.is_empty() {
                        rows.push(MenuItem::header(&title));
                    }
                    let action = format!("box{boxn}SliderValue");
                    rows.push(MenuItem {
                        kind: MenuItemKind::Slider,
                        value: int(&d.state, &action).clamp(0, 100) as u8,
                        ..MenuItem::action(&row_id(index, &action, 0), &title)
                    });
                }
                _ => {}
            }
        }
    }
    if flag(&d.config, "showSettingsButton") {
        rows.push(MenuItem::action(
            &row_id(index, "settingsButtonClicked", 0),
            "BudsLink Settings",
        ));
    }
    rows
}

/// What the menu should show, or `None` to remove it.
pub fn menu(
    devices: &[Device],
    show_text: bool,
    selected: &str,
    icon_ok: impl Fn(&str) -> bool,
) -> Option<Request> {
    if devices.is_empty() {
        return None;
    }
    let mut items = Vec::new();
    for (i, d) in devices.iter().enumerate() {
        if i > 0 {
            items.push(MenuItem::separator());
        }
        items.extend(device_rows(i, d, &icon_ok));
    }
    items.truncate(MAX_MENU_ITEMS);
    let main = devices
        .iter()
        .find(|d| d.path == selected)
        .unwrap_or(&devices[0]);
    let common = text(&main.config, "commonIcon");
    let icon = if valid_icon_name(&common) && icon_ok(&common) {
        common
    } else {
        DEFAULT_ICON.to_owned()
    };
    let level = int(&main.state, "computedBatteryLevel").clamp(0, 100);
    let label = if show_text && level > 0 {
        format!("{level}%")
    } else {
        String::new()
    };
    let alias = if main.alias.is_empty() {
        "BudsLink".to_owned()
    } else {
        trim(main.alias.clone())
    };
    Some(Request::SetPanelMenu {
        key: KEY.into(),
        icon,
        label,
        tooltip: if level > 0 {
            format!("{alias} {level}%")
        } else {
            alias
        },
        items,
        placement: None,
        tone: Default::default(),
    })
}

/// Whether a themed icon is installed in the system's themes, so a
/// BudsLink-private icon name never shows as a missing image.
fn icon_installed(name: &str) -> bool {
    fn walk(dir: &std::path::Path, file: &str, depth: u8) -> bool {
        if depth == 0 {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        entries.filter_map(Result::ok).any(|e| {
            let path = e.path();
            if path.is_dir() {
                walk(&path, file, depth - 1)
            } else {
                e.file_name().to_str() == Some(file)
            }
        })
    }
    let file = format!("{name}.svg");
    ["/usr/share/icons/Adwaita", "/usr/share/icons/hicolor"]
        .iter()
        .any(|root| walk(std::path::Path::new(root), &file, 4))
}

/// Parse `GetManagedObjects` from BlueZ.
pub fn bluez_devices(reply: &glib::Variant) -> Vec<BluezDevice> {
    let objects: HashMap<String, HashMap<String, HashMap<String, glib::Variant>>> =
        reply.child_value(0).get().unwrap_or_default();
    objects
        .values()
        .filter_map(|ifaces| ifaces.get("org.bluez.Device1"))
        .map(|props| BluezDevice {
            connected: props
                .get("Connected")
                .and_then(|v| v.get::<bool>())
                .unwrap_or(false),
            uuids: props
                .get("UUIDs")
                .and_then(|v| v.get::<Vec<String>>())
                .unwrap_or_default(),
        })
        .collect()
}

struct Bus {
    system: Option<gio::DBusConnection>,
    session: Option<gio::DBusConnection>,
}

impl Bus {
    fn call(
        conn: Option<&gio::DBusConnection>,
        dest: &str,
        path: &str,
        iface: &str,
        method: &str,
        args: Option<glib::Variant>,
        activate: bool,
    ) -> Option<glib::Variant> {
        let flags = if activate {
            gio::DBusCallFlags::NONE
        } else {
            gio::DBusCallFlags::NO_AUTO_START
        };
        conn?
            .call_sync(
                Some(dest),
                path,
                iface,
                method,
                args.as_ref(),
                None,
                flags,
                CALL_TIMEOUT_MS,
                gio::Cancellable::NONE,
            )
            .ok()
    }

    fn bluez(&self) -> Vec<BluezDevice> {
        Self::call(
            self.system.as_ref(),
            "org.bluez",
            "/",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            None,
            false,
        )
        .map(|r| bluez_devices(&r))
        .unwrap_or_default()
    }

    fn manager(
        &self,
        method: &str,
        args: Option<glib::Variant>,
        activate: bool,
    ) -> Option<glib::Variant> {
        Self::call(
            self.session.as_ref(),
            BUS_NAME,
            MANAGER_PATH,
            MANAGER_IFACE,
            method,
            args,
            activate,
        )
    }

    fn devices(&self) -> Vec<Device> {
        let Some(reply) = self.manager("ListDevices", None, false) else {
            return Vec::new();
        };
        let paths: Vec<String> = reply
            .child_value(0)
            .iter()
            .filter_map(|p| p.str().map(str::to_owned))
            .collect();
        paths
            .into_iter()
            .filter_map(|path| {
                let props = Self::call(
                    self.session.as_ref(),
                    BUS_NAME,
                    &path,
                    "org.freedesktop.DBus.Properties",
                    "GetAll",
                    Some((DEVICE_IFACE,).to_variant()),
                    false,
                )?;
                let map: HashMap<String, glib::Variant> = props.child_value(0).get()?;
                let s = |k: &str| {
                    map.get(k)
                        .and_then(|v| v.str().map(str::to_owned))
                        .unwrap_or_default()
                };
                let json = |k: &str| serde_json::from_str(&s(k)).unwrap_or(Value::Null);
                Some(Device {
                    alias: s("Alias"),
                    config: json("Config"),
                    state: json("State"),
                    path,
                })
            })
            .collect()
    }
}

enum Work {
    Event(Event),
    /// Something the menu shows may have changed.
    Changed,
    Quit,
}

/// Whether a signal of BlueZ can change [`should_hold`]. A scan changes a
/// device's signal strength many times a second.
fn bluez_news(member: &str, params: &glib::Variant) -> bool {
    if member != "PropertiesChanged" {
        return true;
    }
    if !params.is_type(glib::VariantTy::new("(sa{sv}as)").expect("a signature")) {
        return false;
    }
    let keys = |k: &str| k == "Connected" || k == "UUIDs";
    params.child_value(0).str() == Some("org.bluez.Device1")
        && (params
            .child_value(1)
            .iter()
            .any(|entry| entry.child_value(0).str().is_some_and(keys))
            || params
                .child_value(2)
                .iter()
                .any(|name| name.str().is_some_and(keys)))
}

/// Tell the worker of every change, on a thread of its own: it blocks in
/// its calls, and signals arrive in a main loop.
fn watch(tx: mpsc::Sender<Work>) {
    std::thread::spawn(move || {
        let context = glib::MainContext::new();
        let done = context.with_thread_default(|| {
            let mut signals = Vec::new();
            let mut connections = Vec::new();
            let buses = [
                (gio::BusType::System, "org.bluez"),
                (gio::BusType::Session, BUS_NAME),
            ];
            for (kind, name) in buses {
                let Ok(bus) = gio::bus_get_sync(kind, gio::Cancellable::NONE) else {
                    continue;
                };
                let changed = tx.clone();
                signals.push(bus.subscribe_to_signal(
                    Some(name),
                    None,
                    None,
                    None,
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |signal| {
                        if name != "org.bluez" || bluez_news(signal.signal_name, signal.parameters)
                        {
                            let _ = changed.send(Work::Changed);
                        }
                    },
                ));
                let changed = tx.clone();
                signals.push(bus.subscribe_to_signal(
                    Some("org.freedesktop.DBus"),
                    Some("org.freedesktop.DBus"),
                    Some("NameOwnerChanged"),
                    Some("/org/freedesktop/DBus"),
                    Some(name),
                    gio::DBusSignalFlags::NONE,
                    move |_| {
                        let _ = changed.send(Work::Changed);
                    },
                ));
                connections.push(bus);
            }
            let settings = crate::settings(SCHEMA);
            if let Some(settings) = &settings {
                for key in ["enable-battery-indicator-text", "default-selected-path"] {
                    let changed = tx.clone();
                    crate::watch_setting(settings, key, move || {
                        let _ = changed.send(Work::Changed);
                    });
                }
            }
            // What changed before the subscriptions were in place.
            let _ = tx.send(Work::Changed);
            glib::MainLoop::new(Some(&context), false).run();
        });
        if let Err(e) = done {
            eprintln!("tuna-ext-budslink: watching: {e}");
        }
    });
}

fn worker(sender: Sender, rx: mpsc::Receiver<Work>) {
    let bus = Bus {
        system: gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).ok(),
        session: gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok(),
    };
    let settings = crate::settings(SCHEMA);
    // `Some(at)` once a hold succeeded (the service answered).
    let mut held: Option<Instant> = None;
    let mut last_attempt: Option<Instant> = None;
    let mut version_ok = false;
    let mut shown: Option<Request> = None;
    let mut pending: Option<Work> = None;
    loop {
        let want = should_hold(&bus.bluez());
        if want {
            let due = last_attempt.is_none_or(|t| t.elapsed() >= HEARTBEAT);
            if due {
                last_attempt = Some(Instant::now());
                // The one call allowed to start the app.
                if bus
                    .manager("HoldService", Some((HOLD_ID,).to_variant()), true)
                    .is_some()
                {
                    held = Some(Instant::now());
                }
            }
        } else {
            if held.take().is_some() {
                let _ = bus.manager("ReleaseService", Some((HOLD_ID,).to_variant()), false);
            }
            last_attempt = None;
            version_ok = false;
        }
        let devices: Vec<Device> = if held.is_some() {
            if !version_ok {
                version_ok = bus
                    .manager("ServiceVersion", None, false)
                    .and_then(|v| v.child_value(0).str().map(str::to_owned))
                    .is_some_and(|v| v == SERVICE_VERSION);
            }
            if version_ok {
                bus.devices()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let show_text = settings
            .as_ref()
            .is_some_and(|s| s.boolean("enable-battery-indicator-text"));
        let selected = settings
            .as_ref()
            .map(|s| s.string("default-selected-path").to_string())
            .unwrap_or_default();
        let next = menu(&devices, show_text, &selected, icon_installed);
        if next != shown {
            let sent = match &next {
                Some(request) => sender.send(request),
                None => sender.send(&Request::Remove { key: KEY.into() }),
            };
            if sent.is_err() {
                break;
            }
            shown = next;
        }
        // While earbuds are connected, until the hold is due again.
        let sleep = last_attempt.map_or(RECHECK, |t| HEARTBEAT.saturating_sub(t.elapsed()));
        let work = match pending.take() {
            Some(work) => Ok(work),
            None => rx.recv_timeout(sleep),
        };
        match work {
            Ok(Work::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // One read for all that changed together.
            Ok(Work::Changed) => {
                std::thread::sleep(SETTLE);
                pending = rx.try_iter().find(|w| !matches!(w, Work::Changed));
            }
            Ok(Work::Event(Event::MenuItem { item, value, .. })) => {
                if let Some((index, action, chosen)) = parse_row(&item) {
                    if let Some(device) = devices.get(index) {
                        for (action, value) in ui_actions(&action, chosen, value) {
                            let _ = Bus::call(
                                bus.session.as_ref(),
                                BUS_NAME,
                                &device.path,
                                DEVICE_IFACE,
                                "UiAction",
                                Some((action.as_str(), value).to_variant()),
                                false,
                            );
                        }
                    }
                }
            }
            Ok(Work::Event(_)) => {}
        }
    }
    if held.is_some() {
        let _ = bus.manager("ReleaseService", Some((HOLD_ID,).to_variant()), false);
    }
}

pub fn main() -> io::Result<()> {
    let mut ext = Extension::connect(ID)?;
    let (tx, rx) = mpsc::channel();
    let sender = ext.sender();
    watch(tx.clone());
    let handle = std::thread::spawn(move || worker(sender, rx));
    while let Some(event) = ext.next_event()? {
        if tx.send(Work::Event(event)).is_err() {
            break;
        }
    }
    let _ = tx.send(Work::Quit);
    let _ = handle.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn airpods() -> Device {
        Device {
            path: "/io/github/maniacx/BudsLink/Device0".into(),
            alias: "AirPods Pro".into(),
            config: json!({
                "commonIcon": "earbuds-private-symbolic",
                "battery1Icon": "left", "battery2Icon": "right", "battery3Icon": null,
                "toggle1Title": "Noise Control",
                "toggle1Button1Name": "Off", "toggle1Button2Name": "Transparency",
                "toggle1Button3Name": "Noise Cancellation", "toggle1Button4Name": "",
                "toggle2Title": "",
                "optionsBox1": ["slider", "check-button"],
                "box1SliderTitle": "Ambient Level",
                "box1CheckButton": ["Conversation Awareness", "Personalized Volume"],
                "optionsBox2": ["radio-button"],
                "box2RadioTitle": "Press Speed",
                "box2RadioButton": ["Default", "Slower", "Slowest"],
                "showSettingsButton": true
            }),
            state: json!({
                "computedBatteryLevel": 80,
                "battery1Level": 80, "battery1Status": "discharging",
                "battery2Level": 75, "battery2Status": "charging",
                "battery3Level": 0, "battery3Status": "not-reported",
                "toggle1State": 3, "toggle1Visible": true,
                "toggle2Visible": false,
                "optionsBoxVisible": 1, "box1SliderValue": 40,
                "box1CheckButton1State": 1, "box1CheckButton2State": 0
            }),
        }
    }

    fn items(r: &Request) -> &[MenuItem] {
        match r {
            Request::SetPanelMenu { items, .. } => items,
            _ => panic!("{r:?}"),
        }
    }

    #[test]
    fn hold_only_for_connected_supported_devices() {
        let airpods = BluezDevice {
            connected: true,
            uuids: vec![
                "0000110b-0000-1000-8000-00805f9b34fb".into(),
                SUPPORTED_UUIDS[0].to_uppercase(),
            ],
        };
        assert!(should_hold(std::slice::from_ref(&airpods)));
        assert!(!should_hold(&[BluezDevice {
            connected: false,
            ..airpods.clone()
        }]));
        assert!(!should_hold(&[BluezDevice {
            connected: true,
            uuids: vec!["0000110b-0000-1000-8000-00805f9b34fb".into()],
        }]));
        assert!(!should_hold(&[]));
    }

    #[test]
    fn config_and_state_become_menu_rows() {
        let r = menu(&[airpods()], true, "", |_| false).unwrap();
        let Request::SetPanelMenu {
            icon,
            label,
            tooltip,
            ..
        } = &r
        else {
            panic!()
        };
        assert_eq!(icon, DEFAULT_ICON, "private icon not installed");
        assert_eq!(label, "80%");
        assert_eq!(tooltip, "AirPods Pro 80%");
        let rows = items(&r);
        assert_eq!(rows[0].label, "AirPods Pro");
        assert_eq!(
            (rows[1].kind, rows[1].label.as_str(), rows[1].value),
            (MenuItemKind::Gauge, "Left", 80)
        );
        assert_eq!(
            (rows[2].label.as_str(), rows[2].detail.as_str()),
            ("Right", "Right 75% ⚡")
        );
        assert_eq!(rows[3].label, "Noise Control");
        let anc = rows
            .iter()
            .find(|i| i.label == "Noise Cancellation")
            .unwrap();
        assert!(anc.checked && anc.kind == MenuItemKind::Segment);
        assert_eq!(anc.id, "0:toggle1State:3");
        // Box 1 is visible: its slider and checks, not box 2's radios.
        let slider = rows
            .iter()
            .find(|i| i.kind == MenuItemKind::Slider)
            .unwrap();
        assert_eq!(
            (slider.id.as_str(), slider.value),
            ("0:box1SliderValue:0", 40)
        );
        let ca = rows
            .iter()
            .find(|i| i.label == "Conversation Awareness")
            .unwrap();
        assert!(ca.checked);
        assert_eq!(ca.id, "0:box1CheckButton1State:0", "pressing turns it off");
        let pv = rows
            .iter()
            .find(|i| i.label == "Personalized Volume")
            .unwrap();
        assert_eq!(pv.id, "0:box1CheckButton2State:1");
        assert!(!rows.iter().any(|i| i.label == "Slower"));
        assert_eq!(rows.last().unwrap().id, "0:settingsButtonClicked:0");
        assert!(!rows.iter().any(|i| i.label == "Transparency" && i.checked));
    }

    #[test]
    fn radio_boxes_and_icons() {
        let mut d = airpods();
        d.state["optionsBoxVisible"] = json!(2);
        d.state["box2RadioButtonState"] = json!(2);
        let r = menu(&[d], false, "", |n| n == "earbuds-private-symbolic").unwrap();
        let Request::SetPanelMenu { icon, label, .. } = &r else {
            panic!()
        };
        assert_eq!(icon, "earbuds-private-symbolic");
        assert!(label.is_empty(), "battery text off");
        let rows = items(&r);
        assert!(rows
            .iter()
            .any(|i| i.label == "Press Speed" && i.kind == MenuItemKind::Header));
        let slower = rows.iter().find(|i| i.label == "Slower").unwrap();
        assert!(slower.checked);
        assert_eq!(slower.id, "0:box2RadioButtonState:2");
    }

    #[test]
    fn no_devices_removes_the_menu_and_many_rows_are_capped() {
        assert!(menu(&[], true, "", |_| true).is_none());
        let many: Vec<Device> = (0..10).map(|_| airpods()).collect();
        let r = menu(&many, true, "", |_| true).unwrap();
        assert!(items(&r).len() <= MAX_MENU_ITEMS);
    }

    #[test]
    fn row_ids_round_trip_and_reject_other_actions() {
        assert_eq!(
            parse_row("1:box3CheckButton2State:1"),
            Some((1, "box3CheckButton2State".into(), 1))
        );
        assert_eq!(
            parse_row("0:toggle2State:4"),
            Some((0, "toggle2State".into(), 4))
        );
        assert_eq!(
            parse_row("0:box1SliderValue:0"),
            Some((0, "box1SliderValue".into(), 0))
        );
        assert_eq!(
            ui_actions("box1SliderValue", 0, Some(70)),
            [
                ("box1SliderIsDragging".to_string(), 1),
                ("box1SliderValue".to_string(), 70),
                ("box1SliderIsDragging".to_string(), 0),
            ]
        );
        assert!(ui_actions("box1SliderValue", 0, None).is_empty());
        assert_eq!(parse_row("0:box1SliderIsDragging:1"), None);
        assert_eq!(parse_row("x:toggle1State:1"), None);
        assert_eq!(parse_row("0:toggle1State"), None);
    }

    #[test]
    fn only_what_changes_the_hold_is_news_from_bluez() {
        let changed = |iface: &str, key: &str| {
            let changed = HashMap::from([(key.to_owned(), true.to_variant())]);
            (iface, changed, Vec::<String>::new()).to_variant()
        };
        let news = |v| bluez_news("PropertiesChanged", &v);
        assert!(news(changed("org.bluez.Device1", "Connected")));
        assert!(news(changed("org.bluez.Device1", "UUIDs")));
        assert!(!news(changed("org.bluez.Device1", "RSSI")));
        assert!(!news(changed("org.bluez.Battery1", "Percentage")));
        assert!(bluez_news("InterfacesAdded", &().to_variant()));
    }

    #[test]
    fn bluez_reply_parses() {
        let mut props: HashMap<String, glib::Variant> = HashMap::new();
        props.insert("Connected".into(), true.to_variant());
        props.insert(
            "UUIDs".into(),
            vec![SUPPORTED_UUIDS[3].to_string()].to_variant(),
        );
        let mut ifaces: HashMap<String, HashMap<String, glib::Variant>> = HashMap::new();
        ifaces.insert("org.bluez.Device1".into(), props);
        ifaces.insert("org.bluez.Adapter1".into(), HashMap::new());
        let mut objects = HashMap::new();
        objects.insert(
            glib::variant::ObjectPath::try_from("/org/bluez/hci0/dev_X".to_string()).unwrap(),
            ifaces,
        );
        let reply = glib::Variant::tuple_from_iter([objects.to_variant()]);
        let devices = bluez_devices(&reply);
        assert_eq!(devices.len(), 1);
        assert!(should_hold(&devices));
    }
}
