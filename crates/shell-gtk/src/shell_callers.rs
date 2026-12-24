//! Who may call `org.gnome.Shell`'s methods. The list is GNOME's
//! `DBusSenderChecker` allowlist (shellDBus.js): Settings, the media-keys
//! daemon and the GNOME portal backend. Harnesses set
//! `TUNA_SHELL_DBUS_UNRESTRICTED=1`, GNOME's unsafe mode.
//!
//! This file is shared: another shell can include it by path
//! (`#[path = ...]`) instead of writing its own check. So it uses only the
//! `gio` and `glib` crates: nothing from `gtk4`, nothing from this crate.

use gio::prelude::*;

/// GNOME's DBusSenderChecker allowlist for these methods.
pub const ALLOWED_SENDERS: &[&str] = &[
    "org.gnome.Settings",
    "org.gnome.SettingsDaemon.MediaKeys",
    "org.freedesktop.impl.portal.desktop.gnome",
];

const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

/// Hand `invocation` back when `sender` may call `method`. Otherwise answer
/// it with AccessDenied and return `None`: the handler must stop. Call this
/// before reading any argument.
pub fn admit(
    conn: &gio::DBusConnection,
    sender: Option<&str>,
    method: &str,
    invocation: gio::DBusMethodInvocation,
) -> Option<gio::DBusMethodInvocation> {
    if sender_allowed(conn, sender) {
        return Some(invocation);
    }
    invocation.return_dbus_error(ACCESS_DENIED, &format!("{method} is not allowed"));
    None
}

/// Whether `sender` may call, or the harness switch lets every caller in.
fn sender_allowed(conn: &gio::DBusConnection, sender: Option<&str>) -> bool {
    if std::env::var_os("TUNA_SHELL_DBUS_UNRESTRICTED").is_some_and(|v| v == "1") {
        return true;
    }
    owns_allowed_name(conn, sender)
}

/// Whether `sender` (a unique bus name) owns one of the allowlisted names.
fn owns_allowed_name(conn: &gio::DBusConnection, sender: Option<&str>) -> bool {
    let Some(sender) = sender else {
        return false;
    };
    ALLOWED_SENDERS.iter().any(|name| {
        conn.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            Some(&(*name,).to_variant()),
            Some(glib::VariantTy::new("(s)").unwrap()),
            gio::DBusCallFlags::NONE,
            500,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|v| v.get::<(String,)>())
        .is_some_and(|(owner,)| owner == sender)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    const MEDIA_KEYS: &str = "org.gnome.SettingsDaemon.MediaKeys";

    /// A private bus and the shell's connection to it.
    struct Harness {
        daemon: std::process::Child,
        address: String,
        shell: gio::DBusConnection,
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    fn connect(address: &str) -> gio::DBusConnection {
        gio::DBusConnection::for_address_sync(
            address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
        )
        .unwrap()
    }

    fn harness() -> Option<Harness> {
        use std::io::BufRead;
        let mut daemon = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .ok()?;
        let mut address = String::new();
        std::io::BufReader::new(daemon.stdout.take()?)
            .read_line(&mut address)
            .ok()?;
        let address = address.trim().to_owned();
        let shell = connect(&address);
        Some(Harness {
            daemon,
            address,
            shell,
        })
    }

    impl Harness {
        fn allowed(&self, caller: &gio::DBusConnection) -> bool {
            owns_allowed_name(&self.shell, caller.unique_name().as_deref())
        }
    }

    /// Call the bus itself; its reply code for RequestName and ReleaseName.
    fn bus_call(conn: &gio::DBusConnection, method: &str, args: glib::Variant) -> u32 {
        conn.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            method,
            Some(&args),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        )
        .unwrap()
        .get::<(u32,)>()
        .unwrap()
        .0
    }

    fn own(conn: &gio::DBusConnection, name: &str) {
        // 4: do not queue. 1: now the primary owner.
        assert_eq!(bus_call(conn, "RequestName", (name, 4u32).to_variant()), 1);
    }

    #[test]
    fn only_the_current_owner_of_an_allowlisted_name_is_allowed() {
        let Some(h) = harness() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        let first = connect(&h.address);
        let second = connect(&h.address);
        assert!(!h.allowed(&first), "owns no name");
        own(&second, "org.example.Unlisted");
        assert!(!h.allowed(&second), "owns only an unlisted name");

        own(&first, MEDIA_KEYS);
        assert!(h.allowed(&first), "owns the media-keys name");
        assert!(!h.allowed(&second), "another connection owns the name");

        // 1: released.
        assert_eq!(
            bus_call(&first, "ReleaseName", (MEDIA_KEYS,).to_variant()),
            1
        );
        assert!(!h.allowed(&first), "released the name");
    }

    #[test]
    fn a_call_without_a_sender_is_refused() {
        let Some(h) = harness() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        let owner = connect(&h.address);
        own(&owner, MEDIA_KEYS);
        assert!(!owns_allowed_name(&h.shell, None));
    }

    #[test]
    fn an_unlisted_call_is_answered_access_denied() {
        let Some(h) = harness() else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        let context = glib::MainContext::new();
        let _guard = context.acquire().unwrap();
        context
            .with_thread_default(|| {
                let node = gio::DBusNodeInfo::for_xml(
                    r#"<node><interface name="org.gnome.Shell">
                    <method name="ShowApplications"/></interface></node>"#,
                )
                .unwrap();
                let _object = h
                    .shell
                    .register_object(
                        "/org/gnome/Shell",
                        &node.lookup_interface("org.gnome.Shell").unwrap(),
                    )
                    .method_call(|conn, sender, _, _, method, _, invocation| {
                        if let Some(invocation) = admit(&conn, sender, method, invocation) {
                            invocation.return_value(None);
                        }
                    })
                    .build()
                    .unwrap();
                let caller = connect(&h.address);
                let call = || {
                    let reply: Rc<RefCell<Option<Result<glib::Variant, glib::Error>>>> =
                        Rc::default();
                    let out = reply.clone();
                    caller.call(
                        h.shell.unique_name().as_deref(),
                        "/org/gnome/Shell",
                        "org.gnome.Shell",
                        "ShowApplications",
                        None,
                        None,
                        gio::DBusCallFlags::NONE,
                        5000,
                        gio::Cancellable::NONE,
                        move |r| *out.borrow_mut() = Some(r),
                    );
                    while reply.borrow().is_none() {
                        context.iteration(true);
                    }
                    reply.take().unwrap()
                };
                let refused = call().unwrap_err();
                assert_eq!(
                    gio::DBusError::remote_error(&refused).as_deref(),
                    Some(ACCESS_DENIED)
                );
                assert!(refused
                    .message()
                    .contains("ShowApplications is not allowed"));
                own(&caller, MEDIA_KEYS);
                assert!(call().is_ok());
            })
            .unwrap();
    }
}
