//! `dbus-talk` with real processes (#1903): extensions launched by
//! `supervisor::launch` against a private `dbus-daemon`, behind the
//! `xdg-dbus-proxy` the supervisor starts for them.
//!
//! In a file of their own because `launch` reads the bus addresses and
//! `XDG_RUNTIME_DIR` from the process environment: [`Bus`] sets them
//! while holding a lock, so these tests take turns.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tuna_extension::sandbox::landlock_abi;
use tuna_extension::supervisor::launch;
use tuna_extension::Manifest;
include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/support/write_executable.rs"
));

const DECLARED: &str = "org.tuna.test.Declared";
const UNDECLARED: &str = "org.tuna.test.Undeclared";
/// The extension called the declared name and not the undeclared one.
const FILTERED: i32 = 0;
/// The undeclared name answered.
const UNFILTERED: i32 = 11;

static TURN: Mutex<()> = Mutex::new(());

/// A program on `PATH`.
fn find(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
}

/// A private bus, standing in for both the session and the system bus,
/// on which [`DECLARED`] and [`UNDECLARED`] are owned and answer.
struct Bus {
    daemon: Child,
    dir: tempfile::TempDir,
    gdbus: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

impl Bus {
    /// `None`, saying so, when a program the tests need is missing;
    /// with `TUNA_REQUIRE_DBUS_PROXY=1` that is a failure.
    fn start() -> Option<Self> {
        let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let programs = ["dbus-daemon", "gdbus", "xdg-dbus-proxy"];
        if let Some(missing) = programs.iter().find(|p| find(p).is_none()) {
            assert!(
                std::env::var("TUNA_REQUIRE_DBUS_PROXY").as_deref() != Ok("1"),
                "TUNA_REQUIRE_DBUS_PROXY=1 but {missing} is missing"
            );
            eprintln!("skipped: no {missing}");
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type>\
                 <listen>unix:path={}</listen><listen>unix:abstract={}</listen>\
                 <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
                 <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy>\
                 </busconfig>",
                dir.path().join("bus").display(),
                abstract_name(),
            ),
        )
        .unwrap();
        let mut daemon = Command::new(find("dbus-daemon").unwrap())
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--nopidfile", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // It prints its addresses once it listens on them.
        let mut line = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let bus = Self {
            daemon,
            gdbus: find("gdbus").unwrap(),
            _turn: turn,
            dir,
        };
        assert!(line.starts_with("unix:"), "dbus-daemon did not start");
        let run = bus.path("run");
        std::fs::create_dir(&run).unwrap();
        std::env::set_var("XDG_RUNTIME_DIR", &run);
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", bus.address());
        std::env::set_var("DBUS_SYSTEM_BUS_ADDRESS", bus.address());
        for name in [DECLARED, UNDECLARED] {
            serve(&bus.path("bus"), name);
        }
        Some(bus)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn address(&self) -> String {
        format!("unix:path={}", self.path("bus").display())
    }

    /// Where the supervisor keeps one directory per running proxy.
    fn proxies(&self) -> PathBuf {
        self.path("run").join("tuna/extension-bus")
    }

    /// An extension that is the shell script `body`.
    fn extension(&self, sandbox: &str, body: &str) -> Manifest {
        let id = "org.tuna.test.Bus";
        let exec = self.path("extension");
        write_executable(&exec, &format!("#!/bin/sh\n{body}\n"));
        let text = format!(
            "id = \"{id}\"\nname = \"Bus\"\nexec = \"{}\"\napi = 1\n[sandbox]\nfs-read = [\"{}\"]\n{sandbox}",
            exec.display(),
            self.gdbus.display(),
        );
        Manifest::parse(&text, Path::new(&format!("/t/{id}.toml")), true).unwrap()
    }

    /// Run it to completion: its exit code.
    fn run(&self, sandbox: &str, body: &str) -> i32 {
        let mut launched = launch(&self.extension(sandbox, body)).expect("launch");
        launched.child.wait().unwrap().code().unwrap_or(-1)
    }

    /// A shell command that succeeds when `name` answers on `bus`.
    fn ping(&self, bus: &str, name: &str) -> String {
        format!(
            "{} call --{bus} --timeout 5 --dest {name} --object-path / \
             --method org.freedesktop.DBus.Peer.Ping",
            self.gdbus.display()
        )
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn abstract_name() -> String {
    format!("tuna-dbus-proxy-test-{}", std::process::id())
}

/// Own `name` on the bus at `socket` and answer every call to it with an
/// empty reply, until the bus goes away. The crate has no D-Bus library,
/// and no stock command-line tool owns a name.
fn serve(socket: &Path, name: &str) {
    let mut stream = UnixStream::connect(socket).unwrap();
    let handshake = Some(Duration::from_secs(10));
    stream.set_read_timeout(handshake).unwrap();
    let uid = rustix::process::getuid().as_raw().to_string();
    let hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
    write!(stream, "\0AUTH EXTERNAL {hex}\r\n").unwrap();
    let mut byte = [0];
    while byte[0] != b'\n' {
        stream.read_exact(&mut byte).unwrap();
    }
    stream.write_all(b"BEGIN\r\n").unwrap();
    let bus_call = |serial: u32, member: &str, signature: &str, body: &[u8]| {
        let mut fields = vec![
            (1, 'o', "/org/freedesktop/DBus"),
            (2, 's', "org.freedesktop.DBus"),
            (3, 's', member),
            (6, 's', "org.freedesktop.DBus"),
        ];
        if !signature.is_empty() {
            fields.push((8, 'g', signature));
        }
        message(1, serial, None, &fields, body)
    };
    stream.write_all(&bus_call(1, "Hello", "", &[])).unwrap();
    let mut body = Vec::new();
    put_string(&mut body, name);
    pad(&mut body, 4);
    body.extend(0u32.to_le_bytes());
    stream
        .write_all(&bus_call(2, "RequestName", "su", &body))
        .unwrap();
    // Owned once RequestName is answered; replies carry its serial.
    loop {
        let (kind, _, fields) = read_message(&mut stream).unwrap();
        if kind == 2 && fields.get(&5).map(String::as_str) == Some("2") {
            break;
        }
    }
    stream.set_read_timeout(None).unwrap();
    std::thread::spawn(move || {
        let mut serial = 3;
        while let Some((kind, call, fields)) = read_message(&mut stream) {
            if kind != 1 {
                continue;
            }
            let reply = message(2, serial, Some(call), &[(6, 's', &fields[&7])], &[]);
            serial += 1;
            if stream.write_all(&reply).is_err() {
                return;
            }
        }
    });
}

fn pad(out: &mut Vec<u8>, to: usize) {
    out.resize(out.len().next_multiple_of(to), 0);
}

fn put_string(out: &mut Vec<u8>, text: &str) {
    pad(out, 4);
    out.extend((text.len() as u32).to_le_bytes());
    out.extend(text.as_bytes());
    out.push(0);
}

/// A little-endian D-Bus message with string-like header fields.
fn message(
    kind: u8,
    serial: u32,
    reply_to: Option<u32>,
    fields: &[(u8, char, &str)],
    body: &[u8],
) -> Vec<u8> {
    // The array starts 8-aligned at offset 16, so padding is relative.
    let mut array = Vec::new();
    if let Some(reply_to) = reply_to {
        array.extend([5, 1, b'u', 0]);
        array.extend(reply_to.to_le_bytes());
    }
    for (code, signature, value) in fields {
        pad(&mut array, 8);
        array.extend([*code, 1, *signature as u8, 0]);
        if *signature == 'g' {
            array.push(value.len() as u8);
            array.extend(value.as_bytes());
            array.push(0);
        } else {
            put_string(&mut array, value);
        }
    }
    let mut out = vec![b'l', kind, 0, 1];
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(serial.to_le_bytes());
    out.extend((array.len() as u32).to_le_bytes());
    out.extend(array);
    pad(&mut out, 8);
    out.extend(body);
    out
}

/// The next message's type, serial and header fields, as text.
fn read_message(stream: &mut UnixStream) -> Option<(u8, u32, BTreeMap<u8, String>)> {
    let mut head = [0; 16];
    stream.read_exact(&mut head).ok()?;
    let word = |bytes: &[u8], at: usize| {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
    };
    let (body_len, serial, array_len) = (word(&head, 4), word(&head, 8), word(&head, 12));
    let mut rest = vec![0; array_len.next_multiple_of(8) + body_len];
    stream.read_exact(&mut rest).ok()?;
    let mut fields = BTreeMap::new();
    let mut at = 0;
    while at < array_len {
        at = at.next_multiple_of(8);
        let (code, signature) = (rest[at], rest[at + 2]);
        at += 4;
        let value = if signature == b'u' {
            at += 4;
            word(&rest, at - 4).to_string()
        } else {
            let (start, len) = if signature == b'g' {
                (at + 1, rest[at] as usize)
            } else {
                (at + 4, word(&rest, at))
            };
            at = start + len + 1;
            String::from_utf8_lossy(&rest[start..start + len]).into_owned()
        };
        fields.insert(code, value);
    }
    Some((head[1], serial as u32, fields))
}

#[test]
fn dbus_talk_reaches_only_declared_names() {
    let Some(bus) = Bus::start() else { return };
    for kind in ["session", "system"] {
        let body = format!(
            "{} || exit 10\n{} && exit {UNFILTERED}\nexit {FILTERED}",
            bus.ping(kind, DECLARED),
            bus.ping(kind, UNDECLARED),
        );
        let declare = format!("dbus-talk = [\"{DECLARED}\"]\n");
        assert_eq!(bus.run(&declare, &body), FILTERED, "{kind}");
        // An empty list grants no name at all.
        assert_eq!(bus.run("dbus-talk = []\n", &body), 10, "{kind}");
        if kind == "session" {
            // Without the key the session bus is the real one, unfiltered.
            // (The system address is only passed on behind the proxy.)
            assert_eq!(bus.run("", &body), UNFILTERED);
        }
    }
}

#[test]
fn the_real_bus_socket_is_unreachable_under_dbus_talk() {
    if landlock_abi() < 9 {
        // Not a failure even in CI: the runner's kernel may be older.
        eprintln!("skipped: no Landlock pathname-socket rule (ABI 9)");
        return;
    }
    let Some(bus) = Bus::start() else { return };
    let declare = format!("dbus-talk = [\"{DECLARED}\"]\n");
    for address in [bus.address(), format!("unix:abstract={}", abstract_name())] {
        let body = format!(
            "export DBUS_SESSION_BUS_ADDRESS='{address}'\n{} || exit 10\nexit 0",
            bus.ping("session", DECLARED)
        );
        assert_eq!(bus.run("", &body), 0, "{address} answers without the key");
        assert_eq!(bus.run(&declare, &body), 10, "{address}");
    }
}

/// Processes running `xdg-dbus-proxy` for a socket under `dir`.
fn running_proxies(dir: &Path) -> usize {
    let dir = dir.display().to_string();
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|entry| std::fs::read(entry.path().join("cmdline")).ok())
        .filter(|cmdline| {
            let cmdline = String::from_utf8_lossy(cmdline);
            cmdline.contains("xdg-dbus-proxy") && cmdline.contains(&dir)
        })
        .count()
}

#[test]
fn the_proxy_ends_with_its_extension() {
    let Some(bus) = Bus::start() else { return };
    let manifest = bus.extension("dbus-talk = []\n", "exec sleep 30");
    let mut launched = launch(&manifest).expect("launch");
    let dirs = || std::fs::read_dir(bus.proxies()).unwrap().count();
    assert_eq!((running_proxies(&bus.proxies()), dirs()), (1, 1));
    let mode = std::fs::read_dir(bus.proxies())
        .unwrap()
        .flatten()
        .map(|dir| dir.metadata().unwrap().permissions().mode() & 0o777)
        .next();
    assert_eq!(mode, Some(0o700));

    let started = Instant::now();
    launched.child.kill().unwrap();
    launched.child.wait().unwrap();
    drop(launched);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!((running_proxies(&bus.proxies()), dirs()), (0, 0));
}
