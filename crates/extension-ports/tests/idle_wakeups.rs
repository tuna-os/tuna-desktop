//! The ports that stay running must sleep until there is work (#1542):
//! each real binary is started against a fake shell, left alone, and its
//! threads' voluntary context switches (one sleep, so one wakeup) counted.

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use tuna_extension::protocol::{decode_request, write_frame, Event, FrameReader, Request};
use tuna_extension::{Capability, API_VERSION};

/// Killed however the test ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn switches(pid: u32) -> u64 {
    fs::read_dir(format!("/proc/{pid}/task"))
        .unwrap()
        .flatten()
        .filter_map(|task| fs::read_to_string(task.path().join("status")).ok())
        .filter_map(|status| {
            status
                .lines()
                .find_map(|l| l.strip_prefix("voluntary_ctxt_switches:"))
                .and_then(|n| n.trim().parse::<u64>().ok())
        })
        .sum()
}

/// Wakeups of `command` over four idle seconds after it was welcomed.
fn idle_wakeups(command: Command) -> u64 {
    idle_wakeups_granted(command, vec![])
}

/// Start `command` as a port and welcome it.
fn welcomed(mut command: Command, granted: Vec<Capability>) -> (Running, UnixStream, FrameReader) {
    let (shell, port) = UnixStream::pair().unwrap();
    command.stdin(Stdio::from(OwnedFd::from(port)));
    let child = Running(command.spawn().unwrap());
    // `command` holds the port's end of the socket until dropped.
    drop(command);
    shell
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut frames = FrameReader::new();
    frames.read_frame(&mut &shell).unwrap().expect("no hello");
    let welcome = Event::Welcome {
        api: API_VERSION,
        granted,
        features: vec![],
    };
    write_frame(&mut &shell, &welcome).unwrap();
    (child, shell, frames)
}

fn idle_wakeups_granted(command: Command, granted: Vec<Capability>) -> u64 {
    // The shell's end stays open, or the port would exit.
    let (mut child, _shell, _frames) = welcomed(command, granted);
    // Start-up: the first read of the daemon and what it publishes.
    std::thread::sleep(Duration::from_secs(2));
    let before = switches(child.0.id());
    std::thread::sleep(Duration::from_secs(4));
    let woke = switches(child.0.id()) - before;
    assert!(child.0.try_wait().unwrap().is_none(), "the port exited");
    woke
}

/// Without a daemon only the backed-off reconnect wakes it; Taildrop is
/// granted, so its thread counts too.
#[test]
fn tailscale_sleeps_without_a_daemon() {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_tuna-ext-tailscale"));
    command
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env("TUNA_TAILSCALE_SOCKET", home.path().join("no-daemon.sock"));
    let woke = idle_wakeups_granted(command, vec![Capability::SendNotification]);
    assert!(woke <= 2, "woke {woke} times in 4 s idle");
}

/// Command Menu republishes on a settings change, with no poll.
#[test]
fn command_menu_sleeps_until_a_setting_changes() {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_tuna-ext-command-menu"));
    command
        .env("HOME", home.path())
        .env("GSETTINGS_BACKEND", "memory");
    let woke = idle_wakeups(command);
    assert!(woke <= 1, "woke {woke} times in 4 s idle");
}

/// A private session bus and the port on it, with an empty home as its
/// only data directory. `None` (the test skips) without `dbus-daemon`.
fn valent() -> Option<(Running, tempfile::TempDir, Command)> {
    let daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .spawn();
    let Ok(mut daemon) = daemon else {
        eprintln!("SKIP: no dbus-daemon on PATH");
        return None;
    };
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_tuna-ext-valent"));
    command
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_DATA_DIRS", home.path().join("system"))
        .env("GSETTINGS_BACKEND", "memory")
        .env("DBUS_SESSION_BUS_ADDRESS", address.trim());
    Some((Running(daemon), home, command))
}

/// Valent's tile changes by D-Bus signal and file monitor, re-checked
/// every 5 minutes.
#[test]
fn valent_sleeps_until_a_signal() {
    let Some((_daemon, _home, command)) = valent() else {
        return;
    };
    let woke = idle_wakeups(command);
    assert!(woke <= 2, "woke {woke} times in 4 s idle");
}

/// Installing Valent shows the tile at once, and removing it takes the
/// tile away, without a signal from the bus and in directories that did
/// not exist when the port started.
#[test]
fn valent_notices_an_install_without_a_signal() {
    let Some((_daemon, home, command)) = valent() else {
        return;
    };
    // A host's own Valent would show the tile before the test installs it.
    if ["/var/lib/flatpak/exports/share/applications"]
        .iter()
        .any(|d| {
            tuna_extension_ports::valent::APPS
                .iter()
                .any(|app| std::path::Path::new(d).join(app.desktop_file).exists())
        })
    {
        eprintln!("SKIP: Valent is installed here");
        return;
    }
    let (_child, shell, mut frames) = welcomed(command, vec![]);
    shell
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    // Let the port find nothing and start watching.
    std::thread::sleep(Duration::from_secs(1));
    let apps = home.path().join("data/applications");
    fs::create_dir_all(&apps).unwrap();
    let file = apps.join(tuna_extension_ports::valent::APPS[0].desktop_file);
    fs::write(&file, "[Desktop Entry]\n").unwrap();
    let mut next = || {
        let frame = frames
            .read_frame(&mut &shell)
            .expect("the port did not notice")
            .unwrap();
        decode_request(&frame).unwrap()
    };
    let shown = next();
    assert!(
        format!("{shown:?}").contains(tuna_extension_ports::valent::TOGGLE_KEY),
        "{shown:?}"
    );
    fs::remove_file(&file).unwrap();
    assert_eq!(
        next(),
        Request::Remove {
            key: tuna_extension_ports::valent::TOGGLE_KEY.into()
        }
    );
}

/// Power Status waits for the shell and its setting; days passing are a
/// coarse timer's.
#[test]
fn power_status_sleeps_until_told() {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_tuna-ext-power-status"));
    command
        .env("HOME", home.path())
        .env("GSETTINGS_BACKEND", "memory");
    let woke = idle_wakeups(command);
    assert!(woke <= 1, "woke {woke} times in 4 s idle");
}
