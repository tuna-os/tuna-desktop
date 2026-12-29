//! The ports that stay running must sleep until there is work (#1542):
//! each real binary is started against a fake shell, left alone, and its
//! threads' voluntary context switches (one sleep, so one wakeup) counted.

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use tuna_extension::protocol::{write_frame, Event, FrameReader};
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

fn idle_wakeups_granted(mut command: Command, granted: Vec<Capability>) -> u64 {
    let (shell, port) = UnixStream::pair().unwrap();
    command.stdin(Stdio::from(OwnedFd::from(port)));
    let mut child = Running(command.spawn().unwrap());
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

/// Valent's tile changes by D-Bus signal, re-checked every 5 minutes.
#[test]
fn valent_sleeps_until_a_signal() {
    let daemon = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address"])
        .stdout(Stdio::piped())
        .spawn();
    let Ok(mut daemon) = daemon else {
        eprintln!("SKIP valent_sleeps_until_a_signal: no dbus-daemon on PATH");
        return;
    };
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let _daemon = Running(daemon);
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_tuna-ext-valent"));
    command
        .env("HOME", home.path())
        .env("GSETTINGS_BACKEND", "memory")
        .env("DBUS_SESSION_BUS_ADDRESS", address.trim());
    let woke = idle_wakeups(command);
    assert!(woke <= 2, "woke {woke} times in 4 s idle");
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
