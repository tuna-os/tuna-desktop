//! `tuna-ext-valent`: Valent's Quick Settings tile and device menu
//! (docs/extension-ports.md, `tuna_extension_ports::valent`).
//!
//! The default GLib main context delivers Valent's signals
//! (ObjectManager, device properties, action state such as battery) and
//! its bus name coming and going, and a second thread wakes it for the
//! shell's events. Any signal, or an installed file coming or going
//! ([`Installs`]), marks the state dirty; a dirty state is re-read and sent
//! only when the tile changed, so battery, connection and new devices
//! update live.
//! Tuna's Valent build is driven when it runs or is installed, upstream's
//! otherwise (`valent::choose`).

use std::cell::Cell;
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gio::prelude::*;
use tuna_extension::protocol::{Event, Request};
use tuna_extension::sdk::Extension;
use tuna_extension::Capability;
use tuna_extension_ports::valent::{self, App, Device};

const ID: &str = "org.tuna.extensions.Valent";
/// A rare re-check, for what neither a signal nor a file monitor reports.
const RECHECK: Duration = Duration::from_secs(300);

/// The XDG data dirs, plus the Flatpak export dirs (where Valent's
/// Flatpak puts its icon and desktop file).
fn data_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".into())
        .split(':')
        .filter(|d| d.starts_with('/'))
        .map(PathBuf::from)
        .collect();
    match std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        Some(home) => dirs.push(PathBuf::from(home)),
        None => {
            if let Some(home) = std::env::var_os("HOME") {
                dirs.push(PathBuf::from(home).join(".local/share"));
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/flatpak/exports/share"));
    }
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share"));
    dirs
}

fn icon(dirs: &[PathBuf], app: &App) -> &'static str {
    let file = format!("{}.svg", app.icon);
    let found = dirs
        .iter()
        .any(|d| d.join("icons/hicolor/symbolic/apps").join(&file).exists());
    if found {
        app.icon
    } else {
        valent::FALLBACK_ICON
    }
}

fn desktop_installed(dirs: &[PathBuf], app: &App) -> bool {
    dirs.iter()
        .any(|d| d.join("applications").join(app.desktop_file).exists())
}

/// Watches for Valent's desktop file and icon coming and going, which not
/// every bus signals (dbus-broker has no `ActivatableServicesChanged`).
/// A directory that does not exist yet is watched for through its nearest
/// existing parent: a monitor on a missing path would poll.
struct Installs {
    /// The files whose coming or going matters.
    files: Vec<PathBuf>,
    /// One of them, or a directory on the way to one, changed.
    stale: Rc<Cell<bool>>,
    monitors: Vec<gio::FileMonitor>,
}

impl Installs {
    fn new(dirs: &[PathBuf]) -> Self {
        let files = dirs
            .iter()
            .flat_map(|dir| {
                valent::APPS.iter().flat_map(move |app| {
                    [
                        dir.join("applications").join(app.desktop_file),
                        dir.join("icons/hicolor/symbolic/apps")
                            .join(format!("{}.svg", app.icon)),
                    ]
                })
            })
            .collect();
        Self {
            files,
            stale: Rc::new(Cell::new(true)),
            monitors: Vec::new(),
        }
    }

    /// The nearest existing directory above each file.
    fn parents(&self) -> BTreeSet<PathBuf> {
        self.files
            .iter()
            .filter_map(|file| file.ancestors().skip(1).find(|d| d.is_dir()))
            .map(PathBuf::from)
            .collect()
    }

    /// After a change, monitor again from where the directories now are,
    /// marking `dirty` on the next one. Call before reading the files.
    fn arm(&mut self, dirty: &Rc<Cell<bool>>) {
        if !self.stale.replace(false) {
            return;
        }
        loop {
            let parents = self.parents();
            self.monitors = parents
                .iter()
                .filter_map(|dir| self.monitor(dir, dirty))
                .collect();
            // Unless a directory appeared while the monitors were made.
            if self.parents() == parents {
                return;
            }
        }
    }

    fn monitor(&self, dir: &Path, dirty: &Rc<Cell<bool>>) -> Option<gio::FileMonitor> {
        let monitor = gio::File::for_path(dir)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            .map_err(|e| eprintln!("tuna-ext-valent: watching {}: {e}", dir.display()))
            .ok()?;
        let (files, stale, dirty) = (self.files.clone(), self.stale.clone(), dirty.clone());
        monitor.connect_changed(move |_, file, other, _| {
            let ours = [Some(file), other]
                .into_iter()
                .flatten()
                .filter_map(|f| f.path())
                .any(|path| files.iter().any(|f| f.starts_with(&path)));
            if ours {
                stale.set(true);
                dirty.set(true);
            }
        });
        Some(monitor)
    }
}

fn main() -> io::Result<()> {
    let context = glib::MainContext::default();
    let _owner = context
        .acquire()
        .map_err(|e| io::Error::other(e.to_string()))?;
    let ext = Extension::connect(ID)?;
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let dirs = data_dirs();
    let panel = ext.granted(Capability::AddPanelMenu);
    let sender = ext.sender();
    // The shell's events wake the context, so the loop sleeps in it.
    let (events_tx, events) = mpsc::channel();
    let waker = context.clone();
    tuna_extension_ports::forward_events(ext, move |event| {
        let sent = events_tx.send(event).is_ok();
        waker.wakeup();
        sent
    });

    let dirty = Rc::new(Cell::new(true));
    let mut _signals = Vec::new();
    for app in valent::APPS {
        let mark = dirty.clone();
        _signals.push(bus.subscribe_to_signal(
            Some(app.bus_name),
            None,
            None,
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |_| mark.set(true),
        ));
        let mark = dirty.clone();
        _signals.push(bus.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(app.bus_name),
            gio::DBusSignalFlags::NONE,
            move |_| mark.set(true),
        ));
    }

    // An installation or removal that adds or drops a D-Bus service.
    let mark = dirty.clone();
    _signals.push(bus.subscribe_to_signal(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("ActivatableServicesChanged"),
        Some("/org/freedesktop/DBus"),
        None,
        gio::DBusSignalFlags::NONE,
        move |_| mark.set(true),
    ));

    let settings = tuna_extension_ports::settings(valent::SCHEMA);
    // Before the first read: a change must end the sleep below.
    if let Some(settings) = &settings {
        let mark = dirty.clone();
        tuna_extension_ports::watch_setting(settings, valent::SHOW_INDICATORS, move || {
            mark.set(true)
        });
    }
    let mut shown_indicators: Vec<Request> = Vec::new();
    let mut last: Option<Request> = None;
    let mut current: Option<App> = None;
    let mut devices: Vec<Device> = Vec::new();
    let mut showing = false;
    let mut installs = Installs::new(&dirs);
    // A source on the default context, so it also ends the sleep below.
    let recheck = dirty.clone();
    glib::timeout_add_local(RECHECK, move || {
        recheck.set(true);
        glib::ControlFlow::Continue
    });
    loop {
        while context.pending() {
            context.iteration(false);
        }
        let want_indicators = panel
            && settings
                .as_ref()
                .is_some_and(|s| s.boolean(valent::SHOW_INDICATORS));
        // The switch takes effect at once.
        if want_indicators != showing {
            showing = want_indicators;
            dirty.set(true);
        }
        if dirty.replace(false) {
            installs.arm(&dirty);
            current = valent::choose(
                |app| valent::running(&bus, app),
                |app| valent::installed(&bus, app, desktop_installed(&dirs, app)),
            );
            let next = if let Some(app) = &current {
                let active = valent::running(&bus, app);
                devices = if active {
                    valent::fetch_devices(&bus, app)
                } else {
                    Vec::new()
                };
                Some(valent::toggle(active, &devices, icon(&dirs, app)))
            } else {
                // Not installed: no tile until it is.
                devices.clear();
                None
            };
            if next != last {
                match &next {
                    Some(request) => sender.send(request)?,
                    None => sender.send(&Request::Remove {
                        key: valent::TOGGLE_KEY.into(),
                    })?,
                }
                last = next;
            }
            let indicators = if showing {
                valent::indicators(&devices)
            } else {
                Vec::new()
            };
            if indicators != shown_indicators {
                for request in &indicators {
                    if !shown_indicators.contains(request) {
                        sender.send(request)?;
                    }
                }
                for n in indicators.len()..shown_indicators.len() {
                    sender.send(&Request::Remove {
                        key: valent::indicator_key(n),
                    })?;
                }
                shown_indicators = indicators;
            }
        }
        let event = match events.try_recv() {
            Ok(event) => match event? {
                None => return Ok(()),
                Some(event) => event,
            },
            Err(mpsc::TryRecvError::Empty) => {
                // Until a signal, a setting, the re-check or the shell.
                context.iteration(true);
                continue;
            }
            Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
        };
        match event {
            Event::Activate { key, active } if key == valent::TOGGLE_KEY => {
                let Some(app) = &current else { continue };
                let result = if active {
                    valent::start(&bus, app)
                } else {
                    valent::app_action(&bus, app, "quit", None)
                };
                if let Err(e) = result {
                    eprintln!("tuna-ext-valent: {e}");
                }
                dirty.set(true);
            }
            Event::MenuItem { item, .. } => {
                // Valent opens its own windows: it runs with the
                // session's display, which an extension lacks.
                let (Some(app), Some(command)) = (&current, valent::command(&devices, &item))
                else {
                    continue;
                };
                if let Err(e) = valent::run_with_fallback(&bus, app, &command) {
                    eprintln!("tuna-ext-valent: {item}: {e}");
                }
            }
            _ => {}
        }
    }
}
