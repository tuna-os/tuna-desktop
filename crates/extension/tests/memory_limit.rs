//! The memory limit of an extension's systemd scope, enforced by the
//! kernel (#1903): a memory hog launched by the real broker is killed by
//! its cgroup, and the broker counts that as one failure.
//!
//! The broker places extensions only from the user manager's
//! `session.slice`, so this runs there: `scripts/tuna-extension-memory-proof`
//! starts it with `systemd-run --user`. Elsewhere it is skipped, or fails
//! with `TUNA_REQUIRE_SESSION_SLICE=1`.

use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tuna_extension::broker::Contribution;
use tuna_extension::link::{link_reader, FromShell, ToShell};
use tuna_extension::protocol::{write_frame, FrameReader};
use tuna_extension::scope::{in_session_slice, scope_name, EXTENSION_MEMORY_MAX};

const ID: &str = "org.tuna.extensions.MemoryHog";
const WAIT: Duration = Duration::from_secs(30);

struct Broker(Child);

impl Drop for Broker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The next label the extension shows, in the first snapshot or an update.
fn next_label(link: &mut UnixStream, reader: &mut FrameReader) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        assert!(Instant::now() < deadline, "the extension drew nothing");
        let Some(frame) = reader
            .read_frame(link)
            .expect("the broker closed the shell link")
        else {
            continue;
        };
        if let ToShell::Upsert {
            contribution: Contribution::Indicator { label, .. },
            ..
        } = serde_json::from_slice(&frame).unwrap()
        {
            return label;
        }
    }
}

/// The cgroup directory of `pid`'s extension scope, once it is there.
fn wait_for_scope(pid: u32) -> PathBuf {
    let suffix = format!("/app.slice/{}", scope_name(ID, pid));
    let deadline = Instant::now() + WAIT;
    loop {
        let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
        if let Some(path) = cgroup
            .lines()
            .filter_map(|line| line.strip_prefix("0::/"))
            .find(|path| path.ends_with(&suffix))
        {
            return Path::new("/sys/fs/cgroup").join(path);
        }
        assert!(Instant::now() < deadline, "{pid} is still in {cgroup:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn read_limit(scope: &Path, file: &str) -> String {
    let path = scope.join(file);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .trim()
        .to_owned()
}

/// Processes the kernel killed at a memory limit in `slice` or below it.
/// The scope's own count goes away with the scope.
fn oom_kills(slice: &Path) -> u64 {
    read_limit(slice, "memory.events")
        .lines()
        .find_map(|line| line.strip_prefix("oom_kill "))
        .expect("no oom_kill count")
        .parse()
        .unwrap()
}

#[test]
fn a_memory_hog_is_killed_by_its_scope_and_counts_as_one_failure() {
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    if !in_session_slice(&cgroup) {
        assert!(
            std::env::var("TUNA_REQUIRE_SESSION_SLICE").as_deref() != Ok("1"),
            "TUNA_REQUIRE_SESSION_SLICE=1 but the test runs in {cgroup:?}"
        );
        eprintln!("skipped: not in the user manager's session.slice");
        return;
    }

    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let manifest = dir.path().join(format!("{ID}.toml"));
    std::fs::write(
        &manifest,
        format!(
            "id = \"{ID}\"\nname = \"Memory hog\"\nexec = \"{}\"\napi = 1\n\
             capabilities = [\"add-indicator\"]\n",
            env!("CARGO_BIN_EXE_tuna-extension-hello")
        ),
    )
    .unwrap();
    let log = dir.path().join("broker.log");
    let (theirs, mut link) = UnixStream::pair().unwrap();
    let mut broker = Broker(
        Command::new(env!("CARGO_BIN_EXE_tuna-extension-broker"))
            .arg(&manifest)
            .env(
                "TUNA_EXTENSION_BROKER_SOCKET",
                dir.path().join("broker.sock"),
            )
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    link.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let mut reader = link_reader();
    write_frame(
        &mut link,
        &FromShell::SetRevoked {
            revoked: BTreeMap::new(),
        },
    )
    .unwrap();

    // The hog shows its pid, and takes no memory until it is pressed.
    let first: u32 = next_label(&mut link, &mut reader).parse().unwrap();
    let scope = wait_for_scope(first);
    assert_eq!(
        read_limit(&scope, "memory.max"),
        EXTENSION_MEMORY_MAX.to_string()
    );
    // Where the kernel has swap accounting, swap must not extend the limit.
    if scope.join("memory.swap.max").exists() {
        assert_eq!(read_limit(&scope, "memory.swap.max"), "0");
    }
    let slice = scope.parent().unwrap().to_owned();
    let kills = oom_kills(&slice);
    write_frame(
        &mut link,
        &FromShell::Press {
            extension: ID.into(),
            key: "cell".into(),
            active: false,
        },
    )
    .unwrap();

    // Killed and restarted, it shows a new pid; had it lived, "survived".
    let label = next_label(&mut link, &mut reader);
    let log = std::fs::read_to_string(&log).unwrap();
    let second: u32 = label
        .parse()
        .unwrap_or_else(|_| panic!("the hog was not killed: {label}\n{log}"));
    assert_ne!(first, second);
    assert!(
        oom_kills(&slice) > kills,
        "the kernel killed nothing at a memory limit\n{log}"
    );
    let failures: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("; restarting in ") || line.contains("unavailable for this"))
        .collect();
    assert_eq!(failures.len(), 1, "{log}");
    assert!(failures[0].ends_with("; restarting in 1s"), "{log}");
    assert!(broker.0.try_wait().unwrap().is_none(), "the broker exited");
}
