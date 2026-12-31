//! Who a tray item belongs to, for the extensions that stand for some
//! (`tuna_extension::tray`). Both shells ask in the same way.

use gio::prelude::*;
use tuna_extension::tray::basename;
use tuna_shell_host::watcher::split_service;

/// An item's `Id` and the basenames of its owner's executable and
/// `argv[0]`, for superseding rules. Empty parts when unknown.
pub fn read_identity(bus: &gio::DBusConnection, service: &str) -> (String, Vec<String>) {
    let (name, path) = split_service(service);
    let call = |dest: &str, path: &str, iface: &str, method: &str, args: glib::Variant| {
        bus.call_sync(
            Some(dest),
            path,
            iface,
            method,
            Some(&args),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            500,
            gio::Cancellable::NONE,
        )
        .ok()
    };
    let id = call(
        &name,
        &path,
        "org.freedesktop.DBus.Properties",
        "Get",
        ("org.kde.StatusNotifierItem", "Id").to_variant(),
    )
    .and_then(|reply| reply.child_value(0).as_variant())
    .and_then(|v| v.str().map(str::to_owned))
    .unwrap_or_default();
    let pid = call(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "GetConnectionUnixProcessID",
        (name.as_str(),).to_variant(),
    )
    .and_then(|reply| reply.child_value(0).get::<u32>());
    let mut processes = Vec::new();
    if let Some(pid) = pid {
        if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
            processes.push(basename(&exe.to_string_lossy()));
        }
        if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
            if let Some(argv0) = cmdline.split(|b| *b == 0).next() {
                let argv0 = basename(&String::from_utf8_lossy(argv0));
                if !argv0.is_empty() && !processes.contains(&argv0) {
                    processes.push(argv0);
                }
            }
        }
    }
    (id, processes)
}
