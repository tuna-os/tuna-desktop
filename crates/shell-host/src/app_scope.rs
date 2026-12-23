//! Each application the shell launches gets a systemd scope of its own in
//! the user manager's `app.slice`, as GNOME Shell gives it
//! (`gnome_start_systemd_scope`, gnome-desktop 44 `gnome-systemd.c`, called
//! from gnome-shell 51 `shell-app.c` once the launch has a pid).
//!
//! `tuna-session` runs the compositor and this shell in `session.slice`,
//! which uresourced and systemd-oomd protect for the active user. A child
//! starts in its parent's cgroup, so without its own scope every app, and
//! every build started from a terminal it opens, would share that
//! protection and compete with the lock screen for it. Flatpak moves its
//! apps itself (`app-flatpak-*.scope`); this does the same for the rest.
//!
//! The move is asynchronous and best effort, as GNOME's is. It runs only
//! when the shell itself is in `session.slice`: in a nested session, a
//! test or a session left in logind's scope (`TUNA_SESSION_SLICE=0`) apps
//! stay where they start.

use gio::prelude::*;
use std::sync::OnceLock;

/// systemd unit-name escaping, as gnome-desktop's `systemd_unit_name_escape`:
/// ASCII letters, digits, `:`, `_` and `.` stay; every other byte becomes
/// `\xNN` (so `-`, the name's field separator, never appears in an id).
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'_' | b'.') {
            escaped.push(byte as char);
        } else {
            escaped.push_str(&format!("\\x{byte:02x}"));
        }
    }
    escaped
}

/// GNOME's unit name for an app launched with `pid`:
/// `app-gnome-<escaped id without .desktop>-<pid>.scope`. The same name
/// GNOME Shell gives, so xdg-desktop-portal reads the app id from it
/// (`app-<launcher>-<id>-<random>.scope`) and tools that group processes by
/// app see Tuna's launches as they see GNOME's.
pub fn scope_name(app_id: &str, pid: u32) -> String {
    let id = app_id.strip_suffix(".desktop").unwrap_or(app_id);
    format!("app-gnome-{}-{pid}.scope", escape(id))
}

/// Whether `cgroup` (`/proc/self/cgroup`) puts this process in the user
/// manager's `session.slice`, where `tuna-session` runs the session.
pub fn in_session_slice(cgroup: &str) -> bool {
    cgroup
        .lines()
        .filter_map(|line| line.strip_prefix("0::"))
        .any(|path| path.contains(".service/session.slice/"))
}

/// `StartTransientUnit`'s arguments for `unit` holding `pid` in `app.slice`,
/// collected once it is empty or has failed.
pub fn start_arguments(unit: &str, pid: u32) -> gio::glib::Variant {
    use gio::glib::Variant;
    let properties: Vec<(String, Variant)> = vec![
        ("PIDs".into(), vec![pid].to_variant()),
        ("Slice".into(), "app.slice".to_variant()),
        ("CollectMode".into(), "inactive-or-failed".to_variant()),
        (
            "Description".into(),
            "Application launched by Tuna Desktop".to_variant(),
        ),
    ];
    let auxiliary: Vec<(String, Vec<(String, Variant)>)> = Vec::new();
    (unit, "fail", properties, auxiliary).to_variant()
}

/// Memory ceiling for an extension's scope (`MemoryMax`): 512 MiB.
pub const EXTENSION_MEMORY_MAX: u64 = 512 * 1024 * 1024;
/// Swap ceiling for an extension's scope (`MemorySwapMax`): none. `MemoryMax`
/// does not count swap, so with any a hog would be paged out at the limit
/// instead of killed.
pub const EXTENSION_MEMORY_SWAP_MAX: u64 = 0;
/// Task ceiling for an extension's scope (`TasksMax`).
pub const EXTENSION_TASKS_MAX: u64 = 256;
/// CPU ceiling (`CPUQuotaPerSecUSec`): 100% of one CPU, in microseconds
/// of CPU time per second.
pub const EXTENSION_CPU_QUOTA_USEC: u64 = 1_000_000;

/// Unit name for an extension process: `app-tuna-ext-<escaped id>-<pid>.scope`.
pub fn extension_scope_name(id: &str, pid: u32) -> String {
    format!("app-tuna-ext-{}-{pid}.scope", escape(id))
}

/// `StartTransientUnit`'s arguments for an extension's scope: the pid in
/// `app.slice` with memory, task and CPU limits.
pub fn extension_start_arguments(unit: &str, pid: u32) -> gio::glib::Variant {
    use gio::glib::Variant;
    let properties: Vec<(String, Variant)> = vec![
        ("PIDs".into(), vec![pid].to_variant()),
        ("Slice".into(), "app.slice".to_variant()),
        ("CollectMode".into(), "inactive-or-failed".to_variant()),
        ("Description".into(), "Tuna Desktop extension".to_variant()),
        ("MemoryMax".into(), EXTENSION_MEMORY_MAX.to_variant()),
        (
            "MemorySwapMax".into(),
            EXTENSION_MEMORY_SWAP_MAX.to_variant(),
        ),
        ("TasksMax".into(), EXTENSION_TASKS_MAX.to_variant()),
        (
            "CPUQuotaPerSecUSec".into(),
            EXTENSION_CPU_QUOTA_USEC.to_variant(),
        ),
    ];
    let auxiliary: Vec<(String, Vec<(String, Variant)>)> = Vec::new();
    (unit, "fail", properties, auxiliary).to_variant()
}

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::fs::read_to_string("/proc/self/cgroup").is_ok_and(|cgroup| in_session_slice(&cgroup))
    })
}

/// Move the just-launched `pid` of `app_id` into its own app scope.
pub fn place(app_id: &str, pid: u32) {
    if pid == 0 || !enabled() {
        return;
    }
    let bus = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(err) => {
            eprintln!("tuna-shell-host: app scope: no session bus: {err}");
            return;
        }
    };
    let unit = scope_name(app_id, pid);
    bus.call(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        Some(&start_arguments(&unit, pid)),
        Some(gio::glib::VariantTy::new("(o)").expect("static type")),
        gio::DBusCallFlags::NONE,
        5000,
        gio::Cancellable::NONE,
        move |result| {
            if let Err(err) = result {
                eprintln!("tuna-shell-host: app scope {unit}: {err}");
            }
        },
    );
}

/// Move the just-spawned extension `pid` into its own resource-limited
/// scope. Best effort and asynchronous: without the session slice or a
/// user manager the extension keeps running where it was spawned.
pub fn place_extension(id: &str, pid: u32) {
    if pid == 0 || !enabled() {
        return;
    }
    let bus = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(err) => {
            eprintln!("tuna-shell-host: extension scope: no session bus: {err}");
            return;
        }
    };
    let unit = extension_scope_name(id, pid);
    bus.call(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        Some(&extension_start_arguments(&unit, pid)),
        Some(gio::glib::VariantTy::new("(o)").expect("static type")),
        gio::DBusCallFlags::NONE,
        5000,
        gio::Cancellable::NONE,
        move |result| {
            if let Err(err) = result {
                eprintln!("tuna-shell-host: extension scope {unit}: {err}");
            }
        },
    );
}

/// The pid a GIO launch reports in its `launched` signal's platform data.
pub fn launched_pid(platform_data: &gio::glib::Variant) -> Option<u32> {
    gio::glib::VariantDict::new(Some(platform_data))
        .lookup_value("pid", None)
        .and_then(|pid| pid.get::<i32>())
        .and_then(|pid| u32::try_from(pid).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_scopes_are_named_as_gnome_shell_names_them() {
        assert_eq!(
            scope_name("org.gnome.Nautilus.desktop", 4242),
            "app-gnome-org.gnome.Nautilus-4242.scope"
        );
        assert_eq!(
            scope_name("org.gnome.Ptyxis", 7),
            "app-gnome-org.gnome.Ptyxis-7.scope"
        );
        // A dash would split the id; GNOME escapes it, and anything else
        // outside systemd's unit-name alphabet.
        assert_eq!(
            scope_name("firefox-esr.desktop", 9),
            "app-gnome-firefox\\x2desr-9.scope"
        );
        assert_eq!(escape("a b/é"), "a\\x20b\\x2f\\xc3\\xa9");
    }

    #[test]
    fn only_a_shell_in_session_slice_moves_its_launches() {
        assert!(in_session_slice(
            "0::/user.slice/user-1000.slice/user@1000.service/session.slice/tuna-session-2-2563.scope\n"
        ));
        for elsewhere in [
            "0::/user.slice/user-1000.slice/session-2.scope",
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-org.gnome.Ptyxis-7.scope",
            "0::/system.slice/github-runner.service",
            "",
        ] {
            assert!(!in_session_slice(elsewhere), "{elsewhere}");
        }
    }

    #[test]
    fn the_app_scope_holds_the_pid_in_app_slice() {
        let arguments = start_arguments("app-gnome-org.gnome.Nautilus-4242.scope", 4242);
        assert_eq!(arguments.type_().as_str(), "(ssa(sv)a(sa(sv)))");
        let properties = arguments.child_value(2);
        let lookup = |name: &str| {
            (0..properties.n_children())
                .map(|i| properties.child_value(i))
                .find(|p| p.child_value(0).str() == Some(name))
                .map(|p| p.child_value(1).as_variant().expect("boxed value"))
        };
        assert_eq!(lookup("PIDs"), Some(vec![4242u32].to_variant()));
        assert_eq!(lookup("Slice"), Some("app.slice".to_variant()));
        assert_eq!(
            lookup("CollectMode"),
            Some("inactive-or-failed".to_variant())
        );
        assert_eq!(
            arguments.child_value(0).str(),
            Some("app-gnome-org.gnome.Nautilus-4242.scope")
        );
        assert_eq!(arguments.child_value(1).str(), Some("fail"));
    }

    #[test]
    fn extension_scopes_are_named_and_escaped_like_app_scopes() {
        assert_eq!(
            extension_scope_name("org.tuna.extensions.Hello", 77),
            "app-tuna-ext-org.tuna.extensions.Hello-77.scope"
        );
        assert_eq!(
            extension_scope_name("a-b", 1),
            format!("app-tuna-ext-{}-1.scope", escape("a-b"))
        );
        assert_eq!(
            extension_scope_name("a-b", 1),
            "app-tuna-ext-a\\x2db-1.scope"
        );
    }

    #[test]
    fn the_extension_scope_carries_its_limit_properties() {
        let arguments = extension_start_arguments("app-tuna-ext-x-5.scope", 5);
        assert_eq!(arguments.type_().as_str(), "(ssa(sv)a(sa(sv)))");
        let properties = arguments.child_value(2);
        let lookup = |name: &str| {
            (0..properties.n_children())
                .map(|i| properties.child_value(i))
                .find(|p| p.child_value(0).str() == Some(name))
                .map(|p| p.child_value(1).as_variant().expect("boxed value"))
        };
        assert_eq!(lookup("PIDs"), Some(vec![5u32].to_variant()));
        assert_eq!(lookup("Slice"), Some("app.slice".to_variant()));
        for (name, value) in [
            ("MemoryMax", 512u64 * 1024 * 1024),
            ("MemorySwapMax", 0),
            ("TasksMax", 256),
            ("CPUQuotaPerSecUSec", 1_000_000),
        ] {
            let got = lookup(name).unwrap_or_else(|| panic!("{name} missing"));
            assert_eq!(got.type_().as_str(), "t", "{name}");
            assert_eq!(got.get::<u64>(), Some(value), "{name}");
        }
    }

    #[test]
    fn a_gio_launch_reports_its_pid_in_platform_data() {
        let data = gio::glib::VariantDict::new(None);
        data.insert("pid", 1234i32);
        assert_eq!(launched_pid(&data.end()), Some(1234));
        assert_eq!(launched_pid(&gio::glib::VariantDict::new(None).end()), None);
    }
}
