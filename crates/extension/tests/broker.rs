//! The standalone broker keeps extensions alive across shell reconnects.

use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::Serialize;
use tempfile::tempdir;
use tuna_extension::link::{FromShell, ToShell};
use tuna_extension::protocol::{write_frame, FrameReader};

const BROKER: &str = env!("CARGO_BIN_EXE_tuna-extension-broker");
const HELLO: &str = env!("CARGO_BIN_EXE_tuna-extension-hello");
const ID: &str = "org.tuna.extensions.Hello";

fn manifest(dir: &std::path::Path) -> PathBuf {
    let pid_file = dir.join("extension.pid");
    let wrapper = dir.join("hello-wrapper");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec '{}'\n",
            pid_file.display(),
            HELLO
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let capabilities = tuna_extension::Capability::ALL
        .iter()
        .map(|capability| format!("\"{capability}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let path = dir.join(format!("{ID}.toml"));
    std::fs::write(
        &path,
        format!(
            "id = \"{ID}\"\nname = \"Hello\"\nexec = \"{}\"\napi = 1\ncapabilities = [{capabilities}]\n",
            wrapper.display()
        ),
    )
    .unwrap();
    path
}

fn write<T: Serialize>(stream: &mut UnixStream, message: &T) {
    write_frame(stream, message).unwrap();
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

struct Broker(Child);

impl Drop for Broker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn broker_keeps_extension_pid_across_shell_reconnect() {
    let dir = tempdir().unwrap();
    let manifest = manifest(dir.path());
    let pid_file = dir.path().join("extension.pid");
    let (broker_end, mut shell_end_1) = UnixStream::pair().unwrap();
    let inherited_fd = broker_end.as_raw_fd();
    let mut command = Command::new(BROKER);
    command
        .arg("--link-fd")
        .arg("3")
        .arg(manifest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(inherited_fd, 3) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(3, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn().unwrap();
    drop(broker_end);
    let mut broker = Broker(child);
    let broker_pid = broker.0.id();
    let extension_pid = wait_for_pid(&pid_file);
    assert_ne!(
        std::fs::read_link(format!("/proc/{broker_pid}/fd/3")).unwrap(),
        std::fs::read_link(format!("/proc/{extension_pid}/fd/3")).unwrap(),
        "extension inherited the broker's shell-link descriptor"
    );
    let mut reader = FrameReader::new();

    let snapshot: ToShell = read(&mut shell_end_1, &mut reader);
    let ToShell::Snapshot { extensions } = snapshot else {
        panic!("first link frame was not a snapshot");
    };
    assert!(
        extensions.iter().any(|extension| {
            extension.id == ID && extension.contributions.contains_key("toggle")
        }),
        "snapshot did not include Hello's toggle: {extensions:?}"
    );

    let mut shell_end_2 = shell_end_1.try_clone().unwrap();
    drop(shell_end_1);
    assert_eq!(broker.0.id(), broker_pid);
    assert!(broker.0.try_wait().unwrap().is_none(), "broker exited");
    assert_eq!(wait_for_pid(&pid_file), extension_pid);
    assert!(PathBuf::from(format!("/proc/{extension_pid}")).exists());

    write(&mut shell_end_2, &FromShell::Reconnect);
    let snapshot: ToShell = read(&mut shell_end_2, &mut reader);
    let ToShell::Snapshot { extensions } = snapshot else {
        panic!("reconnect did not receive a fresh snapshot");
    };
    assert!(
        extensions.iter().any(|extension| {
            extension.id == ID && extension.contributions.contains_key("toggle")
        }),
        "reconnect snapshot lost contributions: {extensions:?}"
    );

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
