//! The ports whose manifests declare `[sandbox]` still work under it
//! (docs/extensions.md, "Sandbox"): each real binary is launched from its
//! shipped manifest with stand-ins for the programs it runs.
//!
//! The stand-ins need a wrapper as `exec`, so the manifest copy also
//! grants the wrapper's directory and the binary's, as `port_start` in
//! scripts/lib/tuna-extension-shots.sh does.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use tuna_extension::broker::{Contribution, Outcome, Session};
use tuna_extension::protocol::{write_frame, Event, FrameReader, IconTone};
use tuna_extension::supervisor::launch;
use tuna_extension::Manifest;

/// Skip when the kernel lacks the Landlock ABI a test needs, unless
/// `TUNA_REQUIRE_LANDLOCK=1`, which makes the missing ABI a failure.
fn skip_without_landlock(abi: u32) -> bool {
    if tuna_extension::sandbox::landlock_abi() >= abi {
        return false;
    }
    assert!(
        std::env::var("TUNA_REQUIRE_LANDLOCK").as_deref() != Ok("1"),
        "TUNA_REQUIRE_LANDLOCK=1 but the kernel lacks Landlock ABI {abi}"
    );
    eprintln!("skipped: no Landlock ABI {abi}");
    true
}

/// A private `HOME` holding a file no port may read, and a runtime
/// directory. `launch` passes the test process's own environment on.
fn home() -> &'static Path {
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("secret"), "secret").unwrap();
        std::fs::create_dir_all(dir.path().join(".config/dconf")).unwrap();
        std::fs::create_dir_all(dir.path().join("run/dconf")).unwrap();
        std::env::set_var("HOME", dir.path());
        std::env::set_var("XDG_RUNTIME_DIR", dir.path().join("run"));
        for unset in ["XDG_CONFIG_HOME", "XDG_CACHE_HOME", "GSETTINGS_BACKEND"] {
            std::env::remove_var(unset);
        }
        dir
    })
    .path()
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The shipped manifest `id`, run through a wrapper that puts `dir`
/// first on `PATH`.
fn manifest(id: &str, bin: &str, dir: &Path) -> Manifest {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../share/tuna/extensions")
        .join(format!("{id}.toml"));
    let mut m =
        Manifest::parse(&std::fs::read_to_string(&shipped).unwrap(), &shipped, true).unwrap();
    m.exec = dir.join("wrapper");
    script(
        &m.exec,
        &format!("export PATH=\"{}:$PATH\"\nexec \"{bin}\"", dir.display()),
    );
    let sandbox = m.sandbox.as_mut().expect("the manifest declares [sandbox]");
    for granted in [dir, Path::new(bin).parent().unwrap()] {
        sandbox.fs_read.push(granted.display().to_string());
    }
    // Without the filter nothing with `dbus-talk` starts: leave the bus
    // out there, so the filesystem rules are still tested.
    let proxy = tuna_extension::bus_proxy::PROGRAM;
    if sandbox.dbus_talk.is_some() && !Path::new(proxy).exists() {
        assert!(
            std::env::var("TUNA_REQUIRE_DBUS_PROXY").as_deref() != Ok("1"),
            "TUNA_REQUIRE_DBUS_PROXY=1 but {proxy} is missing"
        );
        eprintln!("{id}: D-Bus left unfiltered: no {proxy}");
        sandbox.dbus_talk = None;
    }
    m
}

/// Launch `m` and wait until its contribution `key` satisfies `want`.
fn shows(m: &Manifest, key: &str, want: impl Fn(&Contribution) -> bool) -> bool {
    shows_after(m, &[], key, want).is_some()
}

/// As [`shows`], sending `events` once the extension subscribes to a
/// topic. Returns the session, to see what else it holds.
fn shows_after(
    m: &Manifest,
    events: &[Event],
    key: &str,
    want: impl Fn(&Contribution) -> bool,
) -> Option<Session> {
    let mut launched = launch(m).expect("launch");
    assert!(launched.sandbox.filesystem, "confined");
    launched
        .socket
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let start = Instant::now();
    let mut session = Session::new(m, &BTreeSet::new(), start);
    let mut frames = FrameReader::new();
    let mut found = false;
    let mut sent = false;
    while !found && start.elapsed() < Duration::from_secs(15) {
        let Ok(frame) = frames.read_frame(&mut launched.socket) else {
            break;
        };
        let Some(frame) = frame else { continue };
        match session.handle_frame(&frame, Instant::now()).unwrap() {
            Outcome::Welcome(event) | Outcome::Reply(event) => {
                write_frame(&mut launched.socket, &event).unwrap();
            }
            Outcome::Subscribed if !sent => {
                sent = true;
                for event in events {
                    write_frame(&mut launched.socket, event).unwrap();
                }
            }
            _ => {}
        }
        found = session.contribution(key).is_some_and(&want);
    }
    let _ = launched.child.kill();
    let _ = launched.child.wait();
    found.then_some(session)
}

fn status(topic: &str, value: serde_json::Value) -> Event {
    Event::Status {
        topic: topic.to_owned(),
        value,
    }
}

/// A machine up for an hour whose update was staged `days` days ago.
fn staged(days: u64) -> [Event; 2] {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    [
        status("uptime", serde_json::json!({ "seconds": 3600 })),
        status(
            "restart-pending",
            serde_json::json!({
                "pending": true, "since": now - days * 86_400, "source": "ostree"
            }),
        ),
    ]
}

/// The shipped Power Status manifest, with its settings in a keyfile under
/// `dir` whose `power-button` is `power_button`.
fn power_status(dir: &Path, power_button: bool) -> Manifest {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../share/tuna/extensions/schemas/org.tuna.extensions.power-status.gschema.xml");
    std::fs::copy(shipped, dir.join("power-status.gschema.xml")).unwrap();
    assert!(std::process::Command::new("glib-compile-schemas")
        .arg(dir)
        .status()
        .unwrap()
        .success());
    let keyfile = dir.join("config/glib-2.0/settings");
    std::fs::create_dir_all(&keyfile).unwrap();
    std::fs::write(
        keyfile.join("keyfile"),
        format!("[org/tuna/extensions/power-status]\npower-button={power_button}\n"),
    )
    .unwrap();
    let mut m = manifest(
        "org.tuna.extensions.PowerStatus",
        env!("CARGO_BIN_EXE_tuna-ext-power-status"),
        dir,
    );
    m.exec = dir.join("configured");
    script(
        &m.exec,
        &format!(
            "export TUNA_EXTENSION_SCHEMA_DIR=\"{0}\" GSETTINGS_BACKEND=keyfile \
             XDG_CONFIG_HOME=\"{0}/config\"\nexec \"{0}/wrapper\"",
            dir.display()
        ),
    );
    m
}

#[test]
fn power_status_reports_a_staged_update_under_its_sandbox() {
    if skip_without_landlock(1) {
        return;
    }
    home();
    let dir = tempfile::tempdir().unwrap();
    let m = power_status(dir.path(), false);
    assert!(shows_after(&m, &staged(0), "status", |c| matches!(
        c,
        Contribution::PanelMenu { tooltip, .. } if tooltip == "Restart to finish updating"
    ))
    .is_some());
}

/// The top-bar icon's tone, or with `power-button` the power button's, for
/// an update staged `days` ago, from the real binary.
#[test]
fn power_status_turns_red_once_an_update_has_waited_a_week() {
    if skip_without_landlock(1) {
        return;
    }
    home();
    for (days, tone, tooltip) in [
        (0, IconTone::Warning, "Restart to finish updating"),
        (
            8,
            IconTone::Error,
            "Restart recommended: update waiting 8 days",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let m = power_status(dir.path(), false);
        let session = shows_after(&m, &staged(days), "status", |c| {
            matches!(
                c,
                Contribution::PanelMenu { tooltip: shown, icon, tone: toned, .. }
                    if shown == tooltip && icon == "system-reboot-symbolic" && *toned == tone
            )
        })
        .unwrap_or_else(|| panic!("{days} days: {tooltip}"));
        assert!(session.contribution("power").is_none(), "{days} days");

        let dir = tempfile::tempdir().unwrap();
        let m = power_status(dir.path(), true);
        let session = shows_after(&m, &staged(days), "power", |c| {
            matches!(
                c,
                Contribution::Decoration { tone: shown, .. }
                    if Some(shown.as_str()) == tone.name()
            )
        })
        .unwrap_or_else(|| panic!("{days} days: {tone:?}"));
        assert!(session.contribution("status").is_none(), "{days} days");
    }
}

#[test]
fn syncthing_reaches_only_its_declared_port_under_its_sandbox() {
    if skip_without_landlock(4) {
        return;
    }
    home();
    let dir = tempfile::tempdir().unwrap();
    script(
        &dir.path().join("systemctl"),
        "echo LoadState=loaded\necho ActiveState=active",
    );
    // The manifest names the port, so the fake REST API needs that one.
    let listener = match TcpListener::bind("127.0.0.1:8384") {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("skipped: port 8384 is taken: {e}");
            return;
        }
    };
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let _ = conn.read(&mut [0u8; 4096]);
            let body = r#"{"status":"OK"}"#;
            let _ = write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let subtitle = |want: &'static str| move |c: &Contribution| matches!(c, Contribution::Toggle { subtitle, .. } if subtitle == want);
    let mut m = manifest(
        "org.tuna.extensions.Syncthing",
        env!("CARGO_BIN_EXE_tuna-ext-syncthing"),
        dir.path(),
    );
    assert!(shows(&m, "toggle", subtitle("Running")));
    // Without the declared port the health check is refused.
    if let Some(sandbox) = m.sandbox.as_mut() {
        sandbox.net_connect.clear();
    }
    assert!(shows(&m, "toggle", subtitle("Error")));
}
