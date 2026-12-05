//! `tuna-ext-gsconnect`: GSConnect's Quick Settings toggle and device
//! menu (docs/extension-ports.md, `tuna_extension_ports::gsconnect`).
//!
//! One thread: the default GLib main context delivers the daemon's
//! signals and settings changes between SDK events, which mark the
//! state dirty; a dirty or stale state is re-read with blocking calls
//! and sent only when it changed.

use std::cell::Cell;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use tuna_extension::protocol::{Event, Request};
use tuna_extension::sdk::Extension;
use tuna_extension_ports::gsconnect::{self as gs, Device};

const ID: &str = "org.tuna.extensions.GSConnect";
/// Re-check even without signals (the daemon appearing on the bus is
/// signalled, but an installation is not).
const RECHECK: Duration = Duration::from_secs(10);

fn data_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".into())
        .split(':')
        .filter(|d| d.starts_with('/'))
        .map(PathBuf::from)
        .collect();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share"));
    }
    dirs
}

fn main() -> io::Result<()> {
    let context = glib::MainContext::default();
    let _owner = context
        .acquire()
        .map_err(|e| io::Error::other(e.to_string()))?;
    let mut ext = Extension::connect(ID)?;
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let settings = tuna_extension_ports::settings(gs::SCHEMA);
    let dirs = data_dirs();
    let dir_refs: Vec<&std::path::Path> = dirs.iter().map(PathBuf::as_path).collect();
    let icon = gs::pick_icon(&dir_refs);

    let dirty = Rc::new(Cell::new(true));
    let _daemon_signals = {
        let dirty = dirty.clone();
        bus.subscribe_to_signal(
            Some(gs::BUS_NAME),
            None,
            None,
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |_| dirty.set(true),
        )
    };
    let _owner_signals = {
        let dirty = dirty.clone();
        bus.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(gs::BUS_NAME),
            gio::DBusSignalFlags::NONE,
            move |_| dirty.set(true),
        )
    };
    if let Some(settings) = settings.as_ref() {
        let dirty = dirty.clone();
        settings.connect_changed(Some("enabled"), move |_, _| dirty.set(true));
        // GSConnect starts its daemon whenever the service is enabled.
        if settings.boolean("enabled") && gs::daemon_available(&bus) {
            let _ = gs::start_daemon(&bus);
        }
    }

    let mut last: Option<Request> = None;
    let mut devices: Vec<Device> = Vec::new();
    let mut checked = Instant::now();
    loop {
        while context.pending() {
            context.iteration(false);
        }
        if dirty.replace(false) || checked.elapsed() >= RECHECK {
            checked = Instant::now();
            let next = match settings.as_ref() {
                Some(settings) if gs::daemon_available(&bus) => {
                    devices = gs::fetch_devices(&bus);
                    Some(gs::toggle(settings.boolean("enabled"), &devices, icon))
                }
                // Not installed: no toggle until it is.
                _ => {
                    devices.clear();
                    None
                }
            };
            if next != last {
                match &next {
                    Some(request) => ext.send(request)?,
                    None => ext.send(&Request::Remove {
                        key: gs::TOGGLE_KEY.into(),
                    })?,
                }
                last = next;
            }
        }
        let event = match ext.next_event_timeout(Duration::from_millis(250))? {
            None => return Ok(()),
            Some(None) => continue,
            Some(Some(event)) => event,
        };
        match event {
            Event::Activate { key, active } if key == gs::TOGGLE_KEY => {
                if let Some(settings) = settings.as_ref() {
                    let _ = settings.set_boolean("enabled", active);
                    gio::Settings::sync();
                }
                let result = if active {
                    gs::start_daemon(&bus)
                } else {
                    gs::app_action(&bus, "quit")
                };
                if let Err(e) = result {
                    eprintln!("tuna-ext-gsconnect: {e}");
                }
                dirty.set(true);
            }
            Event::MenuItem { item, .. } if item == gs::SETTINGS_ITEM => {
                // The daemon opens its own preferences window: it runs
                // with the session's display, which an extension lacks.
                if gs::app_action(&bus, "preferences").is_err() {
                    let _ =
                        gs::start_daemon(&bus).and_then(|_| gs::app_action(&bus, "preferences"));
                }
            }
            Event::MenuItem { item, .. } => {
                let shown = gs::shown(&devices);
                let target = gs::parse_item_id(&item)
                    .and_then(|(index, action)| shown.get(index).map(|d| (*d, action)));
                if let Some((device, action)) = target {
                    if let Some(params) = device.params(action) {
                        if let Err(e) = gs::activate_action(&bus, &device.path, action, params) {
                            eprintln!("tuna-ext-gsconnect: {action}: {e}");
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
