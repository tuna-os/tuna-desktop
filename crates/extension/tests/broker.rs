//! The standalone broker keeps extensions alive across shell reconnects.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::Serialize;
use tempfile::TempDir;
use tuna_extension::broker::Contribution;
use tuna_extension::broker_process::{BrokerProcess, BrokerStatus, OWNER_PID_ENV};
use tuna_extension::limits::{HELLO_TIMEOUT_SECONDS, MAX_CONTRIBUTIONS};
use tuna_extension::link::{link_reader, FromShell, LinkState, ShellView, ToShell};
use tuna_extension::protocol::{write_frame, FrameReader};
use tuna_extension::supervisor::{Decision, MAX_RESTARTS};
use tuna_extension::Capability;

const BROKER: &str = env!("CARGO_BIN_EXE_tuna-extension-broker");
const HELLO: &str = env!("CARGO_BIN_EXE_tuna-extension-hello");
const ID: &str = "org.tuna.extensions.Hello";

/// A temporary directory with mode 0700 whatever the umask, as the
/// broker requires of its reconnect socket's directory.
fn tempdir() -> std::io::Result<TempDir> {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}

fn manifest(dir: &std::path::Path) -> PathBuf {
    manifest_for(dir, ID, HELLO)
}

fn manifest_for(dir: &std::path::Path, id: &str, executable: &str) -> PathBuf {
    let pid_file = dir.join("extension.pid");
    let wrapper = dir.join("hello-wrapper");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec '{}'\n",
            pid_file.display(),
            executable
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    manifest_with_exec(dir, id, wrapper.to_str().unwrap())
}

fn manifest_with_exec(dir: &std::path::Path, id: &str, executable: &str) -> PathBuf {
    let capabilities = tuna_extension::Capability::ALL
        .iter()
        .map(|capability| format!("\"{capability}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let path = dir.join(format!("{id}.toml"));
    std::fs::write(
        &path,
        format!(
            "id = \"{id}\"\nname = \"Hello\"\nexec = \"{executable}\"\napi = 1\ncapabilities = [{capabilities}]\nsearch-prefix = \"hi \"\n"
        ),
    )
    .unwrap();
    path
}

fn write<T: Serialize>(stream: &mut UnixStream, message: &T) {
    write_frame(stream, message).unwrap();
}

/// Tell the broker what the user revoked: `capabilities` from `id` and
/// nothing from any other extension.
fn revoke(stream: &mut UnixStream, id: &str, capabilities: &[Capability]) {
    let revoked = BTreeMap::from([(id.to_owned(), capabilities.iter().copied().collect())]);
    write(stream, &FromShell::SetRevoked { revoked });
}

/// Tell the broker nothing is revoked, which lets it launch extensions.
fn revoke_nothing(stream: &mut UnixStream) {
    let revoked = BTreeMap::<String, BTreeSet<Capability>>::new();
    write(stream, &FromShell::SetRevoked { revoked });
}

fn read<T: DeserializeOwned>(stream: &mut UnixStream, reader: &mut FrameReader) -> T {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let frame = reader.read_frame(stream).unwrap().expect("frame");
    serde_json::from_slice(&frame).unwrap()
}

fn wait_for_pid(path: &std::path::Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(pid) = std::fs::read_to_string(path) {
            if let Ok(pid) = pid.trim().parse() {
                return pid;
            }
        }
        assert!(Instant::now() < deadline, "extension did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_pid_count(path: &std::path::Path, count: usize, timeout: Duration) -> Vec<u32> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(pids) = std::fs::read_to_string(path) {
            let pids = pids
                .lines()
                .filter_map(|line| line.trim().parse().ok())
                .collect::<Vec<_>>();
            if pids.len() >= count {
                return pids;
            }
        }
        assert!(Instant::now() < deadline, "extension was not restarted");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Broker(Child);

impl Drop for Broker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct ExtensionProcesses(Vec<u32>);

impl Drop for ExtensionProcesses {
    fn drop(&mut self) {
        for pid in &self.0 {
            let _ = Command::new("kill")
                .arg("-TERM")
                .arg(pid.to_string())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[test]
fn broker_keeps_extension_pid_across_shell_reconnect() {
    let dir = tempdir().unwrap();
    let manifest = manifest(dir.path());
    let pid_file = dir.path().join("extension.pid");
    let socket_path = dir.path().join("broker.sock");
    let (broker_end, mut shell_end_1) = UnixStream::pair().unwrap();
    let mut command = Command::new(BROKER);
    command
        .arg(manifest)
        .env("TUNA_EXTENSION_BROKER_SOCKET", &socket_path)
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let child = command.spawn().unwrap();
    let mut broker = Broker(child);
    revoke_nothing(&mut shell_end_1);
    let broker_pid = broker.0.id();
    let extension_pid = wait_for_pid(&pid_file);
    let shell_link = std::fs::read_link(format!("/proc/{broker_pid}/fd/0")).unwrap();
    let extension_fds = std::fs::read_dir(format!("/proc/{extension_pid}/fd")).unwrap();
    assert!(
        extension_fds
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_link(entry.path()).ok())
            .all(|target| target != shell_link),
        "extension inherited the broker's shell-link descriptor"
    );
    let mut reader = link_reader();

    let view = connect_shell(&mut shell_end_1, &mut reader);
    assert_eq!(keys(&view, ID), ["cell", "toggle"]);

    drop(shell_end_1);
    assert_eq!(broker.0.id(), broker_pid);
    assert!(broker.0.try_wait().unwrap().is_none(), "broker exited");
    assert_eq!(wait_for_pid(&pid_file), extension_pid);
    assert!(PathBuf::from(format!("/proc/{extension_pid}")).exists());

    let mut shell_end_2 = UnixStream::connect(&socket_path).unwrap();
    let mut reader = link_reader();
    let view = connect_shell(&mut shell_end_2, &mut reader);
    assert_eq!(keys(&view, ID), ["cell", "toggle"]);

    write(
        &mut shell_end_2,
        &FromShell::Press {
            extension: ID.into(),
            key: "cell".into(),
            active: false,
        },
    );
    let update = loop {
        let update: ToShell = read(&mut shell_end_2, &mut reader);
        if matches!(
            update,
            ToShell::Upsert { ref extension, ref key, .. }
                if extension == ID && key == "cell"
        ) {
            break update;
        }
    };
    assert!(matches!(
        update,
        ToShell::Upsert {
            contribution: tuna_extension::broker::Contribution::Indicator { ref label, .. },
            ..
        } if label == "Hello ×1"
    ));
    assert_eq!(wait_for_pid(&pid_file), extension_pid);
    assert!(PathBuf::from(format!("/proc/{extension_pid}")).exists());
    assert!(broker.0.try_wait().unwrap().is_none(), "broker exited");
}

#[test]
fn broker_restarts_an_extension_that_never_sends_hello() {
    let dir = tempdir().unwrap();
    let pid_file = dir.path().join("extension.pid");
    let wrapper = dir.path().join("never-hello");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho $$ >> '{}'\nexec sleep 3600\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let manifest = manifest_with_exec(dir.path(), ID, wrapper.to_str().unwrap());
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .arg(manifest)
        .env(
            "TUNA_EXTENSION_BROKER_SOCKET",
            dir.path().join("broker.sock"),
        )
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _broker = Broker(child);
    revoke_nothing(&mut shell_end);

    let mut extension_processes = ExtensionProcesses(vec![wait_for_pid(&pid_file)]);
    let pids = wait_for_pid_count(&pid_file, 2, Duration::from_secs(HELLO_TIMEOUT_SECONDS + 4));
    extension_processes.0.extend(pids.iter().copied());
    assert_ne!(
        pids[0], pids[1],
        "the hung extension process was not replaced"
    );
}

#[test]
fn broker_delivers_notifications_and_routes_their_actions() {
    let dir = tempdir().unwrap();
    let id = "org.tuna.extensions.BrokerNotify";
    let manifest = manifest_for(dir.path(), id, HELLO);
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .arg(manifest)
        .env(
            "TUNA_EXTENSION_BROKER_SOCKET",
            dir.path().join("broker.sock"),
        )
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _broker = Broker(child);
    revoke_nothing(&mut shell_end);
    let mut reader = link_reader();

    connect_shell(&mut shell_end, &mut reader);
    let notification: serde_json::Value = read(&mut shell_end, &mut reader);
    assert_eq!(notification["type"], "notification");
    assert_eq!(notification["extension"], id);
    assert_eq!(notification["title"], "Broker notification");
    assert_eq!(
        notification["body"],
        "Notification delivered through the broker."
    );
    assert_eq!(notification["icon"], "face-smile-symbolic");
    assert_eq!(notification["id"], "broker-test");
    assert_eq!(notification["actions"][0]["id"], "open");
    assert_eq!(notification["actions"][0]["label"], "Open");

    write(
        &mut shell_end,
        &serde_json::json!({
            "type": "notification_action",
            "extension": id,
            "id": "broker-test",
            "action": "open"
        }),
    );
    let update: serde_json::Value = read(&mut shell_end, &mut reader);
    assert_eq!(update["type"], "upsert");
    assert_eq!(update["extension"], id);
    assert_eq!(update["key"], "notification-action");
    assert_eq!(
        update["contribution"]["Indicator"]["label"],
        "broker-test:open"
    );
}

/// Apply frames to `view` until `done`; the link closing is a failure.
fn read_until(
    stream: &mut UnixStream,
    reader: &mut FrameReader,
    view: &mut ShellView,
    done: impl Fn(&ToShell, &ShellView) -> bool,
) {
    stream
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "the expected state never came");
        let frame = reader
            .read_frame(stream)
            .expect("the broker closed the shell link");
        if let Some(frame) = frame {
            let message: ToShell = serde_json::from_slice(&frame).unwrap();
            view.apply(message.clone());
            if done(&message, view) {
                return;
            }
        }
    }
}

/// The broker finds a fixture marker and tells a subscribed extension,
/// which looks at no file itself.
#[test]
fn a_restart_marker_reaches_a_subscribed_extension_with_since() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir_all(root.join("run")).unwrap();
    let id = "org.tuna.extensions.SystemStatus";
    let manifest = manifest_for(dir.path(), id, HELLO);
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .arg(manifest)
        .env(
            "TUNA_EXTENSION_BROKER_SOCKET",
            dir.path().join("broker.sock"),
        )
        .env(tuna_extension::system_status::ROOT_ENV, &root)
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _broker = Broker(child);
    revoke_nothing(&mut shell_end);
    let mut reader = link_reader();
    let mut view = connect_shell(&mut shell_end, &mut reader);
    let shows = |view: &ShellView, wanted: &str| {
        view.shown().iter().any(|(_, _, shown)| {
            matches!(shown.contribution, Contribution::Indicator { label, .. } if label == wanted)
        })
    };
    let none = "restart pending=false refused=1";
    if !shows(&view, none) {
        read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
            shows(view, none)
        });
    }

    let marker = std::fs::File::create(root.join("run/reboot-required")).unwrap();
    marker
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    // A poll between the two calls above sends the marker's first mtime.
    read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
        shows(
            view,
            "restart pending=true since=1700000000 source=reboot-required refused=1",
        )
    });
}

#[test]
fn a_burst_from_one_extension_keeps_the_shell_link_open() {
    let dir = tempdir().unwrap();
    let id = "org.tuna.extensions.BrokerBurst";
    let manifest = manifest_for(dir.path(), id, HELLO);
    let pid_file = dir.path().join("extension.pid");
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .arg(manifest)
        .env(
            "TUNA_EXTENSION_BROKER_SOCKET",
            dir.path().join("broker.sock"),
        )
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _broker = Broker(child);
    revoke_nothing(&mut shell_end);
    let extension_pid = wait_for_pid(&pid_file);
    let mut reader = link_reader();
    let press = FromShell::Press {
        extension: id.into(),
        key: "cell".into(),
        active: false,
    };

    let mut view = connect_shell(&mut shell_end, &mut reader);
    write(&mut shell_end, &press);

    // The last update may come as a delta or inside a snapshot.
    read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
        view.shown().iter().any(|(extension, key, shown)| {
            *extension == id
                && *key == "burst"
                && matches!(
                    shown.contribution,
                    Contribution::PanelMenu { label, .. } if label == "40"
                )
        })
    });

    assert_eq!(wait_for_pid(&pid_file), extension_pid);
    assert!(PathBuf::from(format!("/proc/{extension_pid}")).exists());
    write(&mut shell_end, &press);
    write(&mut shell_end, &FromShell::Reconnect);
    read_until(&mut shell_end, &mut reader, &mut view, |message, _| {
        matches!(message, ToShell::SnapshotEnd)
    });
}

/// The keys `id` shows in `view`.
fn keys<'a>(view: &'a ShellView, id: &str) -> Vec<&'a str> {
    view.shown()
        .iter()
        .filter(|(extension, _, _)| *extension == id)
        .map(|(_, key, _)| *key)
        .collect()
}

/// A new shell's view once its first snapshot is complete.
fn connect_shell(stream: &mut UnixStream, reader: &mut FrameReader) -> ShellView {
    let mut view = ShellView::new();
    read_until(stream, reader, &mut view, |_, view| {
        view.state() == LinkState::Connected
    });
    view
}

#[test]
fn full_extensions_leave_room_for_the_others() {
    let dir = tempdir().unwrap();
    // Together over 1 MiB of contributions, all within documented limits.
    let full = ["org.a.BrokerFull", "org.b.BrokerFull", "org.c.BrokerFull"];
    let mut manifests = Vec::new();
    for id in full {
        manifests.push(manifest_with_exec(dir.path(), id, HELLO));
    }
    manifests.push(manifest_with_exec(dir.path(), ID, HELLO));
    let socket_path = dir.path().join("broker.sock");
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .args(manifests)
        .env("TUNA_EXTENSION_BROKER_SOCKET", &socket_path)
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _broker = Broker(child);
    revoke_nothing(&mut shell_end);
    let mut reader = link_reader();
    let mut view = connect_shell(&mut shell_end, &mut reader);
    let complete = |view: &ShellView| {
        full.iter()
            .all(|id| keys(view, id).len() == MAX_CONTRIBUTIONS)
            && keys(view, ID) == ["cell", "toggle"]
    };
    if !complete(&view) {
        read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
            complete(view)
        });
    }

    // A restarted shell gets all of it, and the link still works.
    drop(shell_end);
    let mut shell_end = UnixStream::connect(&socket_path).unwrap();
    let mut reader = link_reader();
    let mut view = connect_shell(&mut shell_end, &mut reader);
    assert!(complete(&view), "the snapshot is missing contributions");
    write(
        &mut shell_end,
        &FromShell::Press {
            extension: ID.into(),
            key: "cell".into(),
            active: false,
        },
    );
    read_until(
        &mut shell_end,
        &mut reader,
        &mut view,
        |message, _| matches!(message, ToShell::Upsert { extension, key, .. } if extension == ID && key == "cell"),
    );
}

#[test]
fn a_disabled_extension_leaves_nothing_in_the_snapshot() {
    let dir = tempdir().unwrap();
    let id = "org.tuna.extensions.BrokerFullExit";
    let socket_path = dir.path().join("broker.sock");
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let mut child = Command::new(BROKER)
        .arg(manifest_with_exec(dir.path(), id, HELLO))
        .arg(manifest_with_exec(dir.path(), ID, HELLO))
        .env("TUNA_EXTENSION_BROKER_SOCKET", &socket_path)
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let log = BufReader::new(child.stderr.take().unwrap());
    let _broker = Broker(child);
    revoke_nothing(&mut shell_end);
    let mut log = log.lines().map(Result::unwrap);
    assert!(
        log.any(|line| line.contains(id) && line.contains("unavailable for this session")),
        "the extension was never turned off"
    );

    drop(shell_end);
    let mut shell_end = UnixStream::connect(&socket_path).unwrap();
    let view = connect_shell(&mut shell_end, &mut link_reader());
    assert!(!view.available(id));
    assert_eq!(keys(&view, id), Vec::<&str>::new());
    assert!(view.available(ID));
    assert_eq!(keys(&view, ID), ["cell", "toggle"]);
}

#[test]
fn a_bad_manifest_does_not_stop_the_other_extensions() {
    let dir = tempdir().unwrap();
    let bad = dir.path().join("org.example.Bad.toml");
    std::fs::write(&bad, "id = 1\n").unwrap();
    let good = manifest_with_exec(dir.path(), ID, HELLO);
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        // The second copy is a duplicate id.
        .args([&bad, &good, &good])
        .env(
            "TUNA_EXTENSION_BROKER_SOCKET",
            dir.path().join("broker.sock"),
        )
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _broker = Broker(child);
    revoke_nothing(&mut shell_end);
    let view = connect_shell(&mut shell_end, &mut link_reader());
    assert_eq!(keys(&view, ID), ["cell", "toggle"]);
}

/// Times the process has blocked so far, i.e. how often it has woken.
fn voluntary_switches(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

/// The idle budget `scripts/tuna-idle-wakeups-proof` holds the compositor
/// and the shell to: one wakeup a second.
fn assert_idle(pid: u32, state: &str) {
    const SECONDS: u64 = 5;
    // Let the work that led to this state finish.
    std::thread::sleep(Duration::from_millis(500));
    let before = voluntary_switches(pid);
    std::thread::sleep(Duration::from_secs(SECONDS));
    let woke = voluntary_switches(pid) - before;
    assert!(
        woke <= SECONDS,
        "idle broker woke {woke} times in {SECONDS} s {state}"
    );
}

#[test]
fn an_idle_broker_sleeps_with_and_without_a_shell() {
    let dir = tempdir().unwrap();
    let manifest = manifest(dir.path());
    let socket_path = dir.path().join("broker.sock");
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .arg(manifest)
        .env("TUNA_EXTENSION_BROKER_SOCKET", &socket_path)
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let broker = Broker(child);
    revoke_nothing(&mut shell_end);
    connect_shell(&mut shell_end, &mut link_reader());

    assert_idle(broker.0.id(), "with a shell connected");
    drop(shell_end);
    assert_idle(broker.0.id(), "with no shell connected");

    let mut shell_end = UnixStream::connect(&socket_path).unwrap();
    connect_shell(&mut shell_end, &mut link_reader());
}

#[test]
fn broker_notices_an_exit_that_leaves_the_socket_open() {
    let dir = tempdir().unwrap();
    let pid_file = dir.path().join("extension.pid");
    let wrapper = dir.path().join("orphan");
    // The script exits at once; `sleep` outlives it, still holding the socket.
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho $$ >> '{}'\nsleep 8 <&0 &\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let manifest = manifest_with_exec(dir.path(), ID, wrapper.to_str().unwrap());
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .arg(manifest)
        .env(
            "TUNA_EXTENSION_BROKER_SOCKET",
            dir.path().join("broker.sock"),
        )
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _broker = Broker(child);
    revoke_nothing(&mut shell_end);

    // The restart is due after 1 s. Without the exit itself waking it, the
    // broker would sleep until the initial snapshot's deadline at 5 s.
    wait_for_pid_count(&pid_file, 2, Duration::from_millis(4500));
}

/// Press `id`'s cell and wait until it shows `presses`. The extension
/// draws in order, so `view` then holds everything it drew before.
fn press_cell(
    stream: &mut UnixStream,
    reader: &mut FrameReader,
    view: &mut ShellView,
    id: &str,
    presses: u32,
) {
    write(
        stream,
        &FromShell::Press {
            extension: id.into(),
            key: "cell".into(),
            active: false,
        },
    );
    let expected = format!("Hello ×{presses}");
    read_until(stream, reader, view, |message, _| {
        matches!(
            message,
            ToShell::Upsert {
                extension,
                contribution: Contribution::Indicator { label, .. },
                ..
            } if extension == id && *label == expected
        )
    });
}

#[test]
fn broker_launches_nothing_until_told_what_is_revoked() {
    let dir = tempdir().unwrap();
    let manifest = manifest(dir.path());
    let pid_file = dir.path().join("extension.pid");
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .arg(manifest)
        .env(
            "TUNA_EXTENSION_BROKER_SOCKET",
            dir.path().join("broker.sock"),
        )
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let broker = Broker(child);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!pid_file.exists(), "launched before the first SetRevoked");
    assert_idle(broker.0.id(), "before the first SetRevoked");
    assert!(!pid_file.exists(), "launched before the first SetRevoked");

    // The shell is not left waiting: the extension is unavailable.
    let mut reader = link_reader();
    let mut view = connect_shell(&mut shell_end, &mut reader);
    assert!(!view.available(ID));

    revoke_nothing(&mut shell_end);
    wait_for_pid(&pid_file);
    read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
        keys(view, ID) == ["cell", "toggle"]
    });
}

#[test]
fn broker_withholds_revoked_capabilities_across_reconnects() {
    let dir = tempdir().unwrap();
    let manifest = manifest(dir.path());
    let pid_file = dir.path().join("extension.pid");
    let socket_path = dir.path().join("broker.sock");
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .arg(manifest)
        .env("TUNA_EXTENSION_BROKER_SOCKET", &socket_path)
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _broker = Broker(child);
    let revoked = [Capability::AddQuickSettingsToggle];
    revoke(&mut shell_end, ID, &revoked);
    let mut reader = link_reader();
    let mut view = connect_shell(&mut shell_end, &mut reader);
    press_cell(&mut shell_end, &mut reader, &mut view, ID, 1);
    assert_eq!(keys(&view, ID), ["cell"]);
    let extension_pid = wait_for_pid(&pid_file);

    // The broker remembers the set without being told again.
    drop(shell_end);
    let mut shell_end = UnixStream::connect(&socket_path).unwrap();
    let mut reader = link_reader();
    let mut view = connect_shell(&mut shell_end, &mut reader);
    assert_eq!(keys(&view, ID), ["cell"]);
    assert_eq!(wait_for_pid(&pid_file), extension_pid);

    // The same set again changes nothing; the count shows the process
    // that answers is still the first one.
    revoke(&mut shell_end, ID, &revoked);
    press_cell(&mut shell_end, &mut reader, &mut view, ID, 2);
    assert_eq!(keys(&view, ID), ["cell"]);
    assert_eq!(wait_for_pid(&pid_file), extension_pid);
}

#[test]
fn a_changed_revocation_relaunches_without_spending_the_restart_budget() {
    let dir = tempdir().unwrap();
    let other = "org.tuna.extensions.Other";
    // A directory each, so each has its own pid file.
    let (changed_dir, other_dir) = (dir.path().join("changed"), dir.path().join("other"));
    std::fs::create_dir(&changed_dir).unwrap();
    std::fs::create_dir(&other_dir).unwrap();
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .arg(manifest(&changed_dir))
        .arg(manifest_for(&other_dir, other, HELLO))
        .env(
            "TUNA_EXTENSION_BROKER_SOCKET",
            dir.path().join("broker.sock"),
        )
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _broker = Broker(child);
    revoke_nothing(&mut shell_end);
    let mut reader = link_reader();
    let mut view = connect_shell(&mut shell_end, &mut reader);
    assert_eq!(keys(&view, ID), ["cell", "toggle"]);
    let mut pid = wait_for_pid(&changed_dir.join("extension.pid"));
    let other_pid = wait_for_pid(&other_dir.join("extension.pid"));

    let toggle = [Capability::AddQuickSettingsToggle];
    for round in 0..2 * MAX_RESTARTS {
        let (revoked, expected): (&[_], &[_]) = if round % 2 == 0 {
            (&toggle, &["cell"])
        } else {
            (&[], &["cell", "toggle"])
        };
        revoke(&mut shell_end, ID, revoked);
        read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
            keys(view, ID) == expected
        });
        press_cell(&mut shell_end, &mut reader, &mut view, ID, 1);
        assert_eq!(keys(&view, ID), expected, "round {round}");
        let relaunched = wait_for_pid(&changed_dir.join("extension.pid"));
        assert_ne!(relaunched, pid, "round {round}: not relaunched");
        pid = relaunched;
        assert_eq!(wait_for_pid(&other_dir.join("extension.pid")), other_pid);
    }
    press_cell(&mut shell_end, &mut reader, &mut view, other, 1);
    assert_eq!(keys(&view, other), ["cell", "toggle"]);
}

/// Tell the broker the whole set of enabled extensions.
fn set_extensions(stream: &mut UnixStream, manifests: &[&PathBuf]) {
    let manifests = manifests.iter().map(|path| path.to_path_buf()).collect();
    write(stream, &FromShell::SetExtensions { manifests });
}

/// A broker started with no extensions, and the shell's end of its link.
fn empty_broker(socket_path: &std::path::Path) -> (Broker, UnixStream) {
    let (broker_end, shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .env("TUNA_EXTENSION_BROKER_SOCKET", socket_path)
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    (Broker(child), shell_end)
}

/// A new directory `name` in `dir`, so an extension has its own pid file.
fn subdirectory(dir: &std::path::Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::create_dir(&path).unwrap();
    path
}

fn wait_for_end(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while PathBuf::from(format!("/proc/{pid}")).exists() {
        assert!(Instant::now() < deadline, "process {pid} did not end");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_extension_set_changes_without_touching_the_others() {
    let dir = tempdir().unwrap();
    let other = "org.tuna.extensions.Other";
    let first_dir = subdirectory(dir.path(), "first");
    let second_dir = subdirectory(dir.path(), "second");
    let first = manifest(&first_dir);
    let second = manifest_for(&second_dir, other, HELLO);
    let socket_path = dir.path().join("broker.sock");
    let (_broker, mut shell_end) = empty_broker(&socket_path);
    let mut reader = link_reader();
    let mut view = ShellView::new();

    revoke_nothing(&mut shell_end);
    set_extensions(&mut shell_end, &[&first]);
    read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
        keys(view, ID) == ["cell", "toggle"]
    });
    let first_pid = wait_for_pid(&first_dir.join("extension.pid"));

    // A relative path is skipped, whatever it names.
    let relative = PathBuf::from("relative.toml");
    set_extensions(&mut shell_end, &[&first, &relative, &second]);
    read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
        keys(view, other) == ["cell", "toggle"]
    });
    let second_pid = wait_for_pid(&second_dir.join("extension.pid"));
    // The count shows the process that answers is still the first one.
    press_cell(&mut shell_end, &mut reader, &mut view, ID, 1);
    assert_eq!(wait_for_pid(&first_dir.join("extension.pid")), first_pid);

    // The connected shell learns it is gone, not merely unavailable.
    set_extensions(&mut shell_end, &[&second]);
    read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
        !view.knows(ID)
    });
    assert!(!view.available(ID));
    assert_eq!(keys(&view, ID), Vec::<&str>::new());
    assert!(view.knows(other));
    wait_for_end(first_pid);
    press_cell(&mut shell_end, &mut reader, &mut view, other, 1);
    assert_eq!(wait_for_pid(&second_dir.join("extension.pid")), second_pid);

    // The broker remembers the set, and no longer mentions the first.
    drop(shell_end);
    let mut shell_end = UnixStream::connect(&socket_path).unwrap();
    let mut reader = link_reader();
    let mut view = ShellView::new();
    let snapshot = std::cell::RefCell::new(String::new());
    read_until(&mut shell_end, &mut reader, &mut view, |message, view| {
        *snapshot.borrow_mut() += &serde_json::to_string(message).unwrap();
        view.state() == LinkState::Connected
    });
    assert!(!snapshot.borrow().contains(ID), "{snapshot:?}");
    assert_eq!(keys(&view, other), ["cell", "toggle"]);
    press_cell(&mut shell_end, &mut reader, &mut view, other, 2);
    assert_eq!(wait_for_pid(&second_dir.join("extension.pid")), second_pid);
}

#[test]
fn set_extensions_launches_nothing_before_the_revocations() {
    let dir = tempdir().unwrap();
    let manifest = manifest(dir.path());
    let pid_file = dir.path().join("extension.pid");
    let (_broker, mut shell_end) = empty_broker(&dir.path().join("broker.sock"));
    let mut reader = link_reader();
    let mut view = connect_shell(&mut shell_end, &mut reader);

    set_extensions(&mut shell_end, &[&manifest]);
    // Its registration reaches the shell, so the set was handled.
    read_until(
        &mut shell_end,
        &mut reader,
        &mut view,
        |message, _| matches!(message, ToShell::Unavailable { extension } if extension == ID),
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(!pid_file.exists(), "launched before the first SetRevoked");

    revoke(&mut shell_end, ID, &[Capability::AddQuickSettingsToggle]);
    press_after_launch(&mut shell_end, &mut reader, &mut view);
    assert_eq!(keys(&view, ID), ["cell"]);
    wait_for_pid(&pid_file);
}

/// Wait for the first extension's cell, then press it, so `view` holds
/// all it drew at startup.
fn press_after_launch(stream: &mut UnixStream, reader: &mut FrameReader, view: &mut ShellView) {
    read_until(stream, reader, view, |_, view| {
        keys(view, ID).contains(&"cell")
    });
    press_cell(stream, reader, view, ID, 1);
}

#[test]
fn a_changed_manifest_relaunches_only_that_extension() {
    let dir = tempdir().unwrap();
    let other = "org.tuna.extensions.Other";
    let changed_dir = subdirectory(dir.path(), "changed");
    let other_dir = subdirectory(dir.path(), "other");
    let changed = manifest(&changed_dir);
    let unchanged = manifest_for(&other_dir, other, HELLO);
    let (_broker, mut shell_end) = empty_broker(&dir.path().join("broker.sock"));
    let mut reader = link_reader();
    let mut view = ShellView::new();
    revoke_nothing(&mut shell_end);
    set_extensions(&mut shell_end, &[&changed, &unchanged]);
    read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
        [ID, other]
            .iter()
            .all(|id| keys(view, id) == ["cell", "toggle"])
    });
    let mut pid = wait_for_pid(&changed_dir.join("extension.pid"));
    let other_pid = wait_for_pid(&other_dir.join("extension.pid"));

    // More changes than the restart budget would allow.
    let original = std::fs::read_to_string(&changed).unwrap();
    for round in 0..=MAX_RESTARTS {
        let text = original.replace("name = \"Hello\"", &format!("name = \"Hello {round}\""));
        assert_ne!(text, original);
        std::fs::write(&changed, text).unwrap();
        set_extensions(&mut shell_end, &[&changed, &unchanged]);
        read_until(
            &mut shell_end,
            &mut reader,
            &mut view,
            |message, _| matches!(message, ToShell::Unavailable { extension } if extension == ID),
        );
        press_after_launch(&mut shell_end, &mut reader, &mut view);
        let relaunched = wait_for_pid(&changed_dir.join("extension.pid"));
        assert_ne!(relaunched, pid, "round {round}: not relaunched");
        pid = relaunched;
        assert_eq!(wait_for_pid(&other_dir.join("extension.pid")), other_pid);
    }
    press_cell(&mut shell_end, &mut reader, &mut view, other, 1);
}

/// Ask the broker to restart `id`, as Restart in the Extensions window does.
fn restart(stream: &mut UnixStream, id: &str) {
    write(
        stream,
        &serde_json::json!({"type": "restart", "extension": id}),
    );
}

#[test]
fn a_manual_restart_replaces_only_that_extension() {
    let dir = tempdir().unwrap();
    let other = "org.tuna.extensions.Other";
    let restarted_dir = subdirectory(dir.path(), "restarted");
    let other_dir = subdirectory(dir.path(), "other");
    let restarted = manifest(&restarted_dir);
    let untouched = manifest_for(&other_dir, other, HELLO);
    let (_broker, mut shell_end) = empty_broker(&dir.path().join("broker.sock"));
    let mut reader = link_reader();
    let mut view = ShellView::new();
    revoke_nothing(&mut shell_end);
    set_extensions(&mut shell_end, &[&restarted, &untouched]);
    read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
        [ID, other]
            .iter()
            .all(|id| keys(view, id) == ["cell", "toggle"])
    });
    let mut pid = wait_for_pid(&restarted_dir.join("extension.pid"));
    let other_pid = wait_for_pid(&other_dir.join("extension.pid"));

    // More restarts than the budget would allow, and an unknown id.
    for round in 0..=MAX_RESTARTS {
        restart(&mut shell_end, "org.tuna.extensions.Unknown");
        restart(&mut shell_end, ID);
        read_until(
            &mut shell_end,
            &mut reader,
            &mut view,
            |message, _| matches!(message, ToShell::Unavailable { extension } if extension == ID),
        );
        press_after_launch(&mut shell_end, &mut reader, &mut view);
        let relaunched = wait_for_pid(&restarted_dir.join("extension.pid"));
        assert_ne!(relaunched, pid, "round {round}: not restarted");
        wait_for_end(pid);
        pid = relaunched;
        assert_eq!(wait_for_pid(&other_dir.join("extension.pid")), other_pid);
    }
    // The count shows the process that answers is still the first one.
    press_cell(&mut shell_end, &mut reader, &mut view, other, 1);
}

/// Ask whether `id`'s executable was replaced, as the shell does.
fn check_executable(stream: &mut UnixStream, id: &str) {
    write(
        stream,
        &serde_json::json!({"type": "check_executable", "extension": id}),
    );
}

/// Put a new copy of the sample at `path` in one step, as an update does.
/// `install` writes it, so no process another test forks meanwhile holds
/// it open for writing (ETXTBSY).
fn install_hello(path: &std::path::Path) {
    let staging = path.with_extension("new");
    let status = Command::new("install")
        .args(["-m", "755", HELLO])
        .arg(&staging)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::rename(&staging, path).unwrap();
}

/// The process that runs the file now at `path`: one whose file was
/// replaced since does not count.
fn wait_for_process_of(path: &std::path::Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let pid = std::fs::read_dir("/proc")
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            .find(|pid| {
                std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe == path)
            });
        if let Some(pid) = pid {
            return pid;
        }
        assert!(Instant::now() < deadline, "nothing runs {}", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_replaced_executable_relaunches_only_its_extension() {
    let dir = tempdir().unwrap();
    // As `/proc` names the executables.
    let root = dir.path().canonicalize().unwrap();
    let other = "org.tuna.extensions.Other";
    let (exec, other_exec) = (root.join("replaced"), root.join("other"));
    install_hello(&exec);
    install_hello(&other_exec);
    let manifest = manifest_with_exec(&root, ID, exec.to_str().unwrap());
    let untouched = manifest_with_exec(&root, other, other_exec.to_str().unwrap());
    let socket_path = root.join("broker.sock");
    let (_broker, mut shell) = empty_broker(&socket_path);
    let mut reader = link_reader();
    let mut view = ShellView::new();
    revoke_nothing(&mut shell);
    set_extensions(&mut shell, &[&manifest, &untouched]);
    press_after_launch(&mut shell, &mut reader, &mut view);
    let first = wait_for_process_of(&exec);
    let other_pid = wait_for_process_of(&other_exec);

    // Nothing was replaced. The count shows that the same process answers.
    for id in [ID, other, "org.tuna.extensions.Unknown"] {
        check_executable(&mut shell, id);
    }
    press_cell(&mut shell, &mut reader, &mut view, ID, 2);

    install_hello(&exec);
    check_executable(&mut shell, other);
    check_executable(&mut shell, ID);
    let down = |message: &ToShell, _: &ShellView| matches!(message, ToShell::Unavailable { extension } if extension == ID);
    read_until(&mut shell, &mut reader, &mut view, down);
    press_after_launch(&mut shell, &mut reader, &mut view);
    let second = wait_for_process_of(&exec);
    assert_ne!(second, first);
    wait_for_end(first);
    // Asked again without a new file, it keeps running.
    check_executable(&mut shell, ID);
    press_cell(&mut shell, &mut reader, &mut view, ID, 2);
    assert_eq!(wait_for_process_of(&exec), second);

    // A file that is missing or not executable yet is no new image.
    std::fs::remove_file(&exec).unwrap();
    check_executable(&mut shell, ID);
    press_cell(&mut shell, &mut reader, &mut view, ID, 3);
    std::fs::write(&exec, "half an update").unwrap();
    check_executable(&mut shell, ID);
    press_cell(&mut shell, &mut reader, &mut view, ID, 4);

    // Replaced while no shell is connected, it is found by the next one.
    drop(shell);
    install_hello(&exec);
    let mut shell = UnixStream::connect(&socket_path).unwrap();
    let mut reader = link_reader();
    revoke_nothing(&mut shell);
    set_extensions(&mut shell, &[&manifest, &untouched]);
    check_executable(&mut shell, ID);
    check_executable(&mut shell, other);
    // The first snapshot may be from before the relaunch or after it; only
    // a new process counts from 0.
    let mut view = ShellView::new();
    read_until(&mut shell, &mut reader, &mut view, |_, view| {
        view.shown().iter().any(|(id, _, shown)| {
            *id == ID
                && matches!(shown.contribution,
                    Contribution::Indicator { label, .. } if label == "Hello")
        })
    });
    press_cell(&mut shell, &mut reader, &mut view, ID, 1);
    assert_ne!(wait_for_process_of(&exec), second);
    wait_for_end(second);

    // Through all of it the other extension's first process answers.
    press_cell(&mut shell, &mut reader, &mut view, other, 1);
    assert_eq!(wait_for_process_of(&other_exec), other_pid);
}

#[test]
fn a_spent_budget_is_reported_with_its_reason_until_a_manual_restart() {
    const REASON: &str = "sent a malformed message";
    let dir = tempdir().unwrap();
    let pid_file = dir.path().join("extension.pid");
    let wrapper = dir.path().join("malformed");
    // One frame of one byte that is no JSON, on the broker's socket.
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho $$ >> '{}'\nprintf '\\000\\000\\000\\001x' >&0\nexec sleep 60\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let manifest = manifest_with_exec(dir.path(), ID, wrapper.to_str().unwrap());
    let socket_path = dir.path().join("broker.sock");
    let (_broker, mut shell_end) = empty_broker(&socket_path);
    let mut reader = link_reader();
    revoke_nothing(&mut shell_end);
    set_extensions(&mut shell_end, &[&manifest]);

    // Longer than any backoff leaves the link quiet.
    let reported = |stream: &mut UnixStream, reader: &mut FrameReader| loop {
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let frame = reader.read_frame(stream).unwrap();
        let frame = frame.expect("the failure was never reported");
        let frame: serde_json::Value = serde_json::from_slice(&frame).unwrap();
        if frame["type"] == "failed" {
            assert_eq!(frame["extension"], ID);
            assert_eq!(frame["reason"], REASON);
            break frame["announce"].as_bool().expect("announce");
        }
    };
    assert!(
        reported(&mut shell_end, &mut reader),
        "a new failure asks for a notice"
    );
    let launches = 1 + MAX_RESTARTS;
    let count = || std::fs::read_to_string(&pid_file).unwrap().lines().count();
    assert_eq!(count(), launches, "reported before the budget was spent");

    // A new shell learns it from the snapshot, and listing the extension
    // again does not start it.
    drop(shell_end);
    let mut shell_end = UnixStream::connect(&socket_path).unwrap();
    let mut reader = link_reader();
    set_extensions(&mut shell_end, &[&manifest]);
    assert!(
        !reported(&mut shell_end, &mut reader),
        "the first shell was already asked"
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(count(), launches);

    // Restart gives it a whole new budget, and spending it is news.
    restart(&mut shell_end, ID);
    assert!(reported(&mut shell_end, &mut reader));
    assert_eq!(count(), 2 * launches);

    // Spent again while no shell is connected, the next one is asked.
    restart(&mut shell_end, ID);
    let mut view = ShellView::new();
    read_until(
        &mut shell_end,
        &mut reader,
        &mut view,
        |message, _| matches!(message, ToShell::Unavailable { extension } if extension == ID),
    );
    drop(shell_end);
    wait_for_pid_count(&pid_file, 3 * launches, Duration::from_secs(20));
    std::thread::sleep(Duration::from_millis(500));
    for announce in [true, false] {
        let mut shell_end = UnixStream::connect(&socket_path).unwrap();
        assert_eq!(reported(&mut shell_end, &mut link_reader()), announce);
    }
}

#[test]
fn the_sandbox_status_is_reported_at_launch_and_after_a_reconnect() {
    let dir = tempdir().unwrap();
    let plain = "org.tuna.extensions.Plain";
    // Run directly: a sandboxed wrapper could not write its pid file.
    let sandboxed_manifest = manifest_with_exec(dir.path(), ID, HELLO);
    let mut text = std::fs::read_to_string(&sandboxed_manifest).unwrap();
    text.push_str("[sandbox]\n");
    std::fs::write(&sandboxed_manifest, text).unwrap();
    let plain_manifest = manifest_with_exec(dir.path(), plain, HELLO);

    let socket_path = dir.path().join("broker.sock");
    let (broker_end, mut shell_end) = UnixStream::pair().unwrap();
    let child = Command::new(BROKER)
        .env("TUNA_EXTENSION_BROKER_SOCKET", &socket_path)
        // Where the sandbox makes the extension's private directories.
        .env("XDG_RUNTIME_DIR", subdirectory(dir.path(), "runtime"))
        .env("XDG_CACHE_HOME", subdirectory(dir.path(), "cache"))
        .stdin(Stdio::from(OwnedFd::from(broker_end)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _broker = Broker(child);

    let abi = tuna_extension::sandbox::landlock_abi();
    let expected = BTreeMap::from([
        (
            ID.to_owned(),
            serde_json::json!({
                "filesystem": abi >= 1, "network": abi >= 4, "dbus": "undeclared",
            }),
        ),
        (
            plain.to_owned(),
            serde_json::json!({
                "filesystem": false, "network": false, "dbus": "undeclared",
            }),
        ),
    ]);
    let reported = |stream: &mut UnixStream, reader: &mut FrameReader| {
        let mut statuses = BTreeMap::new();
        while statuses.len() < expected.len() {
            let frame: serde_json::Value = read(stream, reader);
            if frame["type"] == "available" {
                let id = frame["extension"].as_str().unwrap().to_owned();
                statuses.insert(id, frame["sandbox"].clone());
            }
        }
        statuses
    };

    // The first snapshot is empty, so these are the deltas.
    let mut reader = link_reader();
    revoke_nothing(&mut shell_end);
    while read::<ToShell>(&mut shell_end, &mut reader) != ToShell::SnapshotEnd {}
    set_extensions(&mut shell_end, &[&sandboxed_manifest, &plain_manifest]);
    assert_eq!(reported(&mut shell_end, &mut reader), expected);

    drop(shell_end);
    let mut shell_end = UnixStream::connect(&socket_path).unwrap();
    assert_eq!(reported(&mut shell_end, &mut link_reader()), expected);
}

/// The label of the Search sample's cell after `view`'s last frame.
fn search_cell(view: &ShellView) -> String {
    let shown = view.shown();
    let label = shown
        .iter()
        .find_map(|(id, _, shown)| match shown.contribution {
            Contribution::Indicator { label, .. } if *id == SEARCH_ID => Some(label.clone()),
            _ => None,
        });
    label.unwrap_or_default()
}

const SEARCH_ID: &str = "org.tuna.extensions.Search";

/// Searches cross the link as the in-process shell sends them: behind the
/// prefix, with the grant, and only the newest one's rows report back.
#[test]
fn a_search_crosses_the_link_and_its_row_reports_back() {
    let dir = tempdir().unwrap();
    let manifest = manifest_with_exec(dir.path(), SEARCH_ID, HELLO);
    let socket_path = dir.path().join("broker.sock");
    let (_broker, mut shell) = empty_broker(&socket_path);
    let mut reader = link_reader();
    let mut view = ShellView::new();
    let search = |shell: &mut UnixStream, serial: u64, query: &str| {
        write(
            shell,
            &serde_json::json!({
                "type": "search", "extension": SEARCH_ID, "serial": serial, "query": query,
            }),
        );
    };
    let activate = |shell: &mut UnixStream, serial: u64, result: &str| {
        write(
            shell,
            &serde_json::json!({
                "type": "activate_result", "extension": SEARCH_ID, "serial": serial,
                "result": result,
            }),
        );
    };
    // The sample redraws its cell after each event, in order, so its text
    // shows everything that reached it.
    let cell =
        |wanted: &'static str| move |_: &ToShell, view: &ShellView| search_cell(view) == wanted;
    let answer = |message: &ToShell| {
        let message = serde_json::to_value(message).unwrap();
        (message["type"] == "search_results").then_some(message)
    };

    revoke_nothing(&mut shell);
    set_extensions(&mut shell, &[&manifest]);
    let idle = cell("searches=0 last= chosen=");
    read_until(&mut shell, &mut reader, &mut view, idle);

    // The first two are not addressed to it: the next is its first search,
    // and the first answer on the link is to that, with the shell's serial.
    search(&mut shell, 40, "wor hi wor");
    search(&mut shell, 41, "hi ");
    search(&mut shell, 42, "hi Wor");
    read_until(&mut shell, &mut reader, &mut view, |message, _| {
        let Some(answer) = answer(message) else {
            return false;
        };
        assert_eq!(answer["extension"], SEARCH_ID);
        assert_eq!(answer["serial"], 42);
        assert_eq!(answer["results"][0]["id"], "greet:1");
        assert_eq!(answer["results"][0]["label"], "Greet wor");
        true
    });
    let asked = cell("searches=1 last=wor chosen=");
    read_until(&mut shell, &mut reader, &mut view, asked);

    // A choice from an older search, or of a row it never sent, is not
    // passed on: a search after them finds nothing chosen.
    activate(&mut shell, 41, "greet:1");
    activate(&mut shell, 42, "greet:9");
    search(&mut shell, 43, "hi bye");
    let unchosen = cell("searches=2 last=bye chosen=");
    read_until(&mut shell, &mut reader, &mut view, |message, view| {
        assert!(!search_cell(view).ends_with("chosen=greet"));
        unchosen(message, view)
    });

    // A new shell does not inherit the search, even with its serial.
    drop(shell);
    let mut shell = UnixStream::connect(&socket_path).unwrap();
    let mut reader = link_reader();
    let mut view = connect_shell(&mut shell, &mut reader);
    activate(&mut shell, 43, "greet:2");
    search(&mut shell, 1, "hi again");
    let unchosen = cell("searches=3 last=again chosen=");
    read_until(&mut shell, &mut reader, &mut view, |message, view| {
        assert!(!search_cell(view).ends_with("chosen=greet"));
        unchosen(message, view)
    });
    activate(&mut shell, 1, "greet:3");
    let chosen = cell("searches=3 last=again chosen=greet");
    read_until(&mut shell, &mut reader, &mut view, chosen);

    // Without the grant nothing is sent and nothing answered.
    revoke(&mut shell, SEARCH_ID, &[Capability::AddSearchProvider]);
    read_until(
        &mut shell,
        &mut reader,
        &mut view,
        |message, _| matches!(message, ToShell::Unavailable { extension } if extension == SEARCH_ID),
    );
    read_until(&mut shell, &mut reader, &mut view, |message, view| {
        assert_eq!(answer(message), None);
        search_cell(view) == "searches=0 last= chosen="
    });
    search(&mut shell, 44, "hi wor");
    shell
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let passed_on = reader.read_frame(&mut shell).unwrap();
    assert_eq!(passed_on, None, "a revoked search was passed on");
}

#[test]
fn an_unreadable_manifest_leaves_its_extension_running() {
    let dir = tempdir().unwrap();
    let manifest = manifest(dir.path());
    let pid_file = dir.path().join("extension.pid");
    let (_broker, mut shell_end) = empty_broker(&dir.path().join("broker.sock"));
    let mut reader = link_reader();
    let mut view = ShellView::new();
    revoke_nothing(&mut shell_end);
    set_extensions(&mut shell_end, &[&manifest]);
    press_after_launch(&mut shell_end, &mut reader, &mut view);
    let pid = wait_for_pid(&pid_file);

    // The press count shows the process that answers is still the first.
    let original = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, &original[..original.len() / 2]).unwrap();
    set_extensions(&mut shell_end, &[&manifest]);
    press_cell(&mut shell_end, &mut reader, &mut view, ID, 2);

    std::fs::remove_file(&manifest).unwrap();
    set_extensions(&mut shell_end, &[&manifest]);
    press_cell(&mut shell_end, &mut reader, &mut view, ID, 3);

    std::fs::write(&manifest, &original).unwrap();
    set_extensions(&mut shell_end, &[&manifest]);
    press_cell(&mut shell_end, &mut reader, &mut view, ID, 4);
    assert_eq!(wait_for_pid(&pid_file), pid);

    // Left out of the set, it goes, readable or not.
    std::fs::remove_file(&manifest).unwrap();
    set_extensions(&mut shell_end, &[]);
    read_until(&mut shell_end, &mut reader, &mut view, |_, view| {
        !view.knows(ID)
    });
    wait_for_end(pid);
}

#[test]
fn the_reconnect_socket_needs_a_private_directory() {
    let dir = tempdir().unwrap();
    let open = subdirectory(dir.path(), "open");
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    let private = subdirectory(dir.path(), "private");
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&private, &link).unwrap();

    let manifest = manifest(dir.path());
    for parent in [&open, &link] {
        let socket_path = parent.join("broker.sock");
        let (broker_end, _shell_end) = UnixStream::pair().unwrap();
        let child = Command::new(BROKER)
            .arg(&manifest)
            .env("TUNA_EXTENSION_BROKER_SOCKET", &socket_path)
            .stdin(Stdio::from(OwnedFd::from(broker_end)))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut broker = Broker(child);
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = broker.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "the broker accepted {}",
                parent.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(status.code(), Some(2), "{}", parent.display());
        let error = std::io::read_to_string(broker.0.stderr.take().unwrap()).unwrap();
        assert!(
            error.contains("shell reconnect socket directory"),
            "{error}"
        );
        assert!(!socket_path.exists(), "{}", parent.display());
    }
}

/// Connect to a broker that may still be starting, polling its
/// supervisor as the session would.
fn connect_when_up(broker: &mut BrokerProcess, socket_path: &std::path::Path) -> UnixStream {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert_ne!(broker.poll(Instant::now()), BrokerStatus::Unavailable);
        if let Ok(stream) = UnixStream::connect(socket_path) {
            return stream;
        }
        assert!(Instant::now() < deadline, "no broker came up");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_crashing_broker_is_restarted_a_finite_number_of_times() {
    let dir = tempdir().unwrap();
    let manifest = manifest(dir.path());
    let pid_file = dir.path().join("extension.pid");
    let socket_path = dir.path().join("broker.sock");
    let mut broker = BrokerProcess::start(BROKER, &socket_path, Instant::now());
    let mut view = ShellView::new();

    for crash in 0..=MAX_RESTARTS {
        // The shell sees the contributions, from the first broker and
        // from each one that replaces it.
        let mut shell = connect_when_up(&mut broker, &socket_path);
        let mut reader = link_reader();
        revoke_nothing(&mut shell);
        set_extensions(&mut shell, &[&manifest]);
        read_until(&mut shell, &mut reader, &mut view, |_, view| {
            view.state() == LinkState::Connected && keys(view, ID) == ["cell", "toggle"]
        });
        assert!(view.shown().iter().all(|(_, _, shown)| shown.sensitive));
        let extension_pid = wait_for_pid(&pid_file);
        std::fs::remove_file(&pid_file).unwrap();

        let pid = broker.pid().expect("a running broker").to_string();
        let killed = Command::new("kill").args(["-KILL", &pid]).status().unwrap();
        assert!(killed.success());

        // The link closes, so the shell is not left waiting on it.
        shell
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        while reader.read_frame(&mut shell).is_ok_and(|f| f.is_some()) {}
        let decision = view.lost(Instant::now());
        wait_for_end(extension_pid);
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match broker.poll(Instant::now()) {
                BrokerStatus::Running => assert!(Instant::now() < deadline, "crash not noticed"),
                status => break status,
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        if crash < MAX_RESTARTS {
            assert!(matches!(status, BrokerStatus::Restarting { .. }));
            assert!(matches!(decision, Decision::RestartAfter(_)));
            assert_eq!(view.state(), LinkState::Grace);
            assert_eq!(keys(&view, ID), ["cell", "toggle"]);
            assert!(view.shown().iter().all(|(_, _, shown)| !shown.sensitive));
        } else {
            assert_eq!(status, BrokerStatus::Unavailable);
            assert_eq!(decision, Decision::Disable);
        }
    }

    // Both budgets are spent: nothing is drawn, no broker comes back, and
    // connecting fails at once.
    assert_eq!(view.state(), LinkState::Unavailable);
    assert!(!view.available(ID));
    assert!(view.shown().is_empty());
    let later = Instant::now() + Duration::from_secs(3600);
    assert_eq!(broker.poll(later), BrokerStatus::Unavailable);
    assert_eq!(broker.pid(), None);
    assert!(UnixStream::connect(&socket_path).is_err());
}

/// The next session needs the socket of one whose owner was killed.
/// This test runs itself again as that owner.
#[test]
fn a_broker_does_not_outlive_a_killed_owner() {
    const DIR: &str = "TUNA_TEST_OWNED_BROKER_DIR";
    if let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) {
        let socket_path = dir.join("broker.sock");
        let mut broker = BrokerProcess::start(BROKER, &socket_path, Instant::now());
        drop(connect_when_up(&mut broker, &socket_path));
        std::fs::write(dir.join("broker.pid"), broker.pid().unwrap().to_string()).unwrap();
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let dir = tempdir().unwrap();
    let socket_path = dir.path().join("broker.sock");
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_broker_does_not_outlive_a_killed_owner"])
        .env(DIR, dir.path())
        // Not a pipe: a broker that logs to a closed one dies of that.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(Broker)
        .unwrap();
    let pid = wait_for_pid(&dir.path().join("broker.pid"));
    // Whatever becomes of the assertion, leave no broker behind.
    let _cleanup = ExtensionProcesses(vec![pid]);
    owner.0.kill().unwrap();
    owner.0.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while UnixStream::connect(&socket_path).is_ok() {
        assert!(Instant::now() < deadline, "broker {pid} is still running");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The owner can die before the broker asks to follow it.
#[test]
fn a_broker_whose_owner_is_already_gone_exits() {
    let dir = tempdir().unwrap();
    let not_its_parent = std::os::unix::process::parent_id().to_string();
    for (owner, reason) in [
        (not_its_parent.as_str(), "the owner has exited"),
        ("nobody", "must be a process id"),
    ] {
        let socket_path = dir.path().join("broker.sock");
        let (broker_end, _shell_end) = UnixStream::pair().unwrap();
        let child = Command::new(BROKER)
            .env("TUNA_EXTENSION_BROKER_SOCKET", &socket_path)
            .env(OWNER_PID_ENV, owner)
            .stdin(Stdio::from(OwnedFd::from(broker_end)))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut broker = Broker(child);
        let status = wait_for_exit(&mut broker);
        assert_eq!(status.code(), Some(2), "{owner}");
        let error = std::io::read_to_string(broker.0.stderr.take().unwrap()).unwrap();
        assert!(error.contains(reason), "{error}");
        assert!(!socket_path.exists(), "it never listened");
    }
}

fn wait_for_exit(broker: &mut Broker) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = broker.0.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "the broker kept running");
        std::thread::sleep(Duration::from_millis(10));
    }
}
