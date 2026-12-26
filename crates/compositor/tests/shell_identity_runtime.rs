//! The actual nested runtime never takes `org.tuna.Shell.Identity`
//! (#3174, ADR 0020): not as a person's nested session, which is also how a
//! headless session runs, nor as the login screen or initial setup. The
//! DRM side, and what the interface answers, are covered by
//! `shell_identity_dbus::tests`.
//!
//! Needs an X display (CI: `xvfb-run`) and `dbus-daemon`;
//! `TUNA_REQUIRE_SHELL_IDENTITY_RUNTIME=1` makes a missing display a failure.

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/support/write_executable.rs"
));

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn owned(bus: &zbus::Connection, name: &str) -> bool {
    zbus::block_on(async {
        zbus::fdo::DBusProxy::new(bus)
            .await?
            .name_has_owner(name.try_into()?)
            .await
            .map_err(zbus::Error::from)
    })
    .expect("the private bus answers")
}

fn check(mode: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
    let shell = root.join("shell");
    write_executable(&shell, "#!/bin/sh\nexec sleep 60\n");

    let mut daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("private test bus starts");
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let _daemon = Process(daemon);
    let address = address.trim();

    let log = root.join("compositor.log");
    let state = root.join("state.json");
    let child = Command::new(env!("CARGO_BIN_EXE_tuna-compositor"))
        .args(["--backend", "winit", "--socket", "tuna-shell-identity"])
        .args(mode)
        .arg("--shell-bin")
        .arg(&shell)
        .env("DBUS_SESSION_BUS_ADDRESS", address)
        .env("HOME", root)
        .env("XDG_RUNTIME_DIR", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("TUNA_COMPOSITOR_STATE", &state)
        .env("TUNA_XWAYLAND", "0")
        .env("TUNA_FPRINTD_OFF", "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .expect("spawn tuna-compositor");
    let mut compositor = Process(child);
    let bus = zbus::block_on(zbus::connection::Builder::address(address).build()).unwrap();
    // The state snapshot comes from the running loop, after the point where
    // the name would be taken. DisplayConfig, which every mode serves, shows
    // that the compositor is on this bus.
    let end = Instant::now() + Duration::from_secs(30);
    while !state.exists() || !owned(&bus, "org.gnome.Mutter.DisplayConfig") {
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            compositor.0.try_wait().unwrap().is_none(),
            "compositor exited:\n{log}"
        );
        assert!(Instant::now() < end, "compositor never came up:\n{log}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!owned(&bus, "org.tuna.Shell.Identity"), "{mode:?}");
}

#[test]
fn nested_and_greeter_compositors_leave_the_identity_name_free() {
    if std::env::var_os("DISPLAY").is_none() {
        assert!(
            std::env::var_os("TUNA_REQUIRE_SHELL_IDENTITY_RUNTIME").is_none(),
            "Xvfb is required for this proof"
        );
        eprintln!("shell identity runtime proof skipped: needs DISPLAY (CI runs it)");
        return;
    }
    check(&[]);
    check(&["--greeter"]);
    check(&["--initial-setup"]);
}
