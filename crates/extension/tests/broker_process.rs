//! The broker outlives its shell (#1902): a real extension process is
//! started through the broker's service loop, the shell link is dropped
//! and made again, and the extension's pid is unchanged while the new
//! link gets the contributions back in its snapshot. When the session
//! ends (the compositor's socket lock is released) an orphaned broker
//! stops its extensions and exits without waiting out the grace.

use std::collections::BTreeMap;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::{Duration, Instant};

use tuna_extension::discovery::Origin;
use tuna_extension::link::{Command, Update};
use tuna_extension::protocol::{write_frame, FrameReader};
use tuna_extension::service::{serve, Config};

const HELLO: &str = env!("CARGO_BIN_EXE_tuna-extension-hello");
const ID: &str = "org.tuna.extensions.Hello";

struct Shell {
    stream: UnixStream,
    frames: FrameReader,
}

impl Shell {
    fn connect(path: &Path) -> Self {
        let stream = UnixStream::connect(path).expect("connect to the broker");
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        Self {
            stream,
            frames: FrameReader::new(),
        }
    }

    fn send(&mut self, command: &Command) {
        write_frame(&mut self.stream, command).unwrap();
    }

    fn next(&mut self) -> Option<Update> {
        match self.frames.read_frame(&mut self.stream) {
            Ok(Some(frame)) => Some(serde_json::from_slice(&frame).expect("an update")),
            _ => None,
        }
    }

    /// Updates until `done` accepts one, or the deadline.
    fn until(&mut self, what: &str, mut done: impl FnMut(&Update) -> bool) -> Vec<Update> {
        let start = Instant::now();
        let mut seen = Vec::new();
        while start.elapsed() < Duration::from_secs(10) {
            if let Some(update) = self.next() {
                let stop = done(&update);
                seen.push(update);
                if stop {
                    return seen;
                }
            }
        }
        panic!("timed out waiting for {what}; saw {seen:?}");
    }
}

fn pid_and_state(json: &str) -> Option<(u64, String)> {
    let list: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
    let e = list.iter().find(|e| e["id"] == ID)?;
    Some((e["pid"].as_u64()?, e["state"].as_str()?.to_owned()))
}

fn configure(enabled: &[&str]) -> Command {
    Command::Configure {
        enabled: enabled.iter().map(|s| s.to_string()).collect(),
        disable_user_extensions: false,
        revoked: BTreeMap::new(),
    }
}

#[test]
fn extensions_survive_the_shell_and_come_back_in_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let manifests = dir.path().join("manifests");
    std::fs::create_dir(&manifests).unwrap();
    std::fs::write(
        manifests.join(format!("{ID}.toml")),
        format!(
            "id = \"{ID}\"\nname = \"Hello\"\nexec = \"{HELLO}\"\napi = 1\n\
             capabilities = [\"add-indicator\", \"add-quick-settings-toggle\"]\n"
        ),
    )
    .unwrap();
    let socket = dir.path().join("broker.sock");
    let listener: UnixListener = tuna_extension::link::bind(&socket).unwrap().unwrap();
    std::thread::spawn(move || {
        serve(
            listener,
            Config {
                dirs: vec![(manifests, Origin::System)],
                orphan_grace: Duration::from_secs(60),
                session_lock: None,
            },
        )
    });

    // The first shell enables the extension and sees it drawn.
    let mut first = Shell::connect(&socket);
    first.until("the first snapshot", |u| *u == Update::Synced);
    first.send(&configure(&[ID]));
    let mut pid = None;
    let mut drawn = false;
    first.until("the extension running with its cell", |u| {
        match u {
            Update::Upsert { id, key, .. } if id == ID && key == "cell" => drawn = true,
            Update::State { json } => {
                if let Some((p, state)) = pid_and_state(json) {
                    if state == "running" {
                        pid = Some(p);
                    }
                }
            }
            _ => {}
        }
        drawn && pid.is_some()
    });
    let pid = pid.unwrap();

    // The shell dies. Nothing restarts the extension.
    drop(first);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        Path::new(&format!("/proc/{pid}")).exists(),
        "the extension must outlive the shell"
    );

    // The new shell is told what is there, and sends its settings
    // again: the same settings change nothing.
    let mut second = Shell::connect(&socket);
    let snapshot = second.until("the second snapshot", |u| *u == Update::Synced);
    assert_eq!(snapshot.first(), Some(&Update::Reset));
    for key in ["cell", "toggle"] {
        assert!(
            snapshot
                .iter()
                .any(|u| matches!(u, Update::Upsert { id, key: k, .. } if id == ID && k == key)),
            "{key} is in the snapshot: {snapshot:?}"
        );
    }
    let state = snapshot
        .iter()
        .find_map(|u| match u {
            Update::State { json } => pid_and_state(json),
            _ => None,
        })
        .expect("state in the snapshot");
    assert_eq!(state, (pid, "running".to_owned()), "same process");
    second.send(&configure(&[ID]));
    std::thread::sleep(Duration::from_millis(500));
    // Presses reach the same process: the cell counts one.
    second.send(&Command::Press {
        id: ID.into(),
        key: "cell".into(),
        active: false,
    });
    second.until("the press to reach the extension", |u| {
        matches!(u, Update::Upsert { contribution, .. }
            if format!("{contribution:?}").contains("Hello ×1"))
    });

    // Disabling it stops the process.
    second.send(&configure(&[]));
    second.until(
        "the extension gone",
        |u| matches!(u, Update::Gone { id } if id == ID),
    );
}

/// The compositor holds its Wayland socket lock for the whole session. A
/// broker without a shell keeps its extensions while the lock is held (a
/// shell restart), and ends them soon after it is released (the session
/// is over) instead of waiting out the orphan grace.
#[test]
fn an_orphaned_broker_ends_with_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let manifests = dir.path().join("manifests");
    std::fs::create_dir(&manifests).unwrap();
    std::fs::write(
        manifests.join(format!("{ID}.toml")),
        format!(
            "id = \"{ID}\"\nname = \"Hello\"\nexec = \"{HELLO}\"\napi = 1\n\
             capabilities = [\"add-indicator\", \"add-quick-settings-toggle\"]\n"
        ),
    )
    .unwrap();
    // The compositor's lock, held as the compositor would.
    let lock_path = dir.path().join("wayland-test.lock");
    let compositor = std::fs::File::create(&lock_path).unwrap();
    compositor.lock().unwrap();

    let socket = dir.path().join("broker.sock");
    let listener: UnixListener = tuna_extension::link::bind(&socket).unwrap().unwrap();
    let lock = lock_path.clone();
    let broker = std::thread::spawn(move || {
        serve(
            listener,
            Config {
                dirs: vec![(manifests, Origin::System)],
                orphan_grace: Duration::from_secs(600),
                session_lock: Some(lock),
            },
        )
    });

    let mut shell = Shell::connect(&socket);
    shell.until("the first snapshot", |u| *u == Update::Synced);
    shell.send(&configure(&[ID]));
    let mut pid = None;
    shell.until("the extension running", |u| {
        if let Update::State { json } = u {
            if let Some((p, state)) = pid_and_state(json) {
                if state == "running" {
                    pid = Some(p);
                }
            }
        }
        pid.is_some()
    });
    let pid = pid.unwrap();
    let alive = || Path::new(&format!("/proc/{pid}")).exists();

    // The shell goes while the compositor runs: a restart, so nothing ends.
    drop(shell);
    std::thread::sleep(Duration::from_secs(2));
    assert!(!broker.is_finished(), "the broker waits for a new shell");
    assert!(alive(), "the extension outlives the shell");

    // The compositor exits: the broker ends within a heartbeat or two,
    // not after the 600 s grace, and takes its extension with it.
    drop(compositor);
    let start = Instant::now();
    while !broker.is_finished() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "the broker must end with the session"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    broker.join().unwrap();
    let start = Instant::now();
    while alive() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the extension must stop with the broker"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // A removed lock file also means the session is over.
    assert!(tuna_extension::service::session_ended(
        &dir.path().join("gone.lock")
    ));
}
