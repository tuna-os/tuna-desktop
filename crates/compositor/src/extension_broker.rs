//! The opt-in extension broker (ADR 0014, #1902).
//!
//! With [`ENABLE_ENV`]`=1` the compositor runs `tuna-extension-broker`
//! beside the shell it supervises and hands every shell the broker's
//! socket, so extensions outlive a shell restart. Without the switch, on
//! the login screen, or when the broker cannot be prepared, nothing here
//! runs and the shell keeps its in-process broker.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub use tuna_extension::broker_process::RECONNECT_SOCKET_ENV;
use tuna_extension::broker_process::{BrokerProcess, BrokerStatus};

use crate::runtime::sibling_binary;

/// `1` turns the broker on; anything else leaves it off.
pub const ENABLE_ENV: &str = "TUNA_EXTENSION_BROKER";
const BINARY: &str = "tuna-extension-broker";

/// What decides whether and where the broker runs.
struct Setup<'a> {
    enabled: Option<OsString>,
    greeter: bool,
    exe_dir: Option<PathBuf>,
    path_var: Option<OsString>,
    runtime_dir: Option<PathBuf>,
    display: &'a str,
}

/// The running broker. Dropping it kills the broker, and with it every
/// extension; a shell restart does not touch it.
pub struct ExtensionBroker {
    process: BrokerProcess,
    socket: String,
    restart_at: Option<Instant>,
}

impl ExtensionBroker {
    /// Start the session's broker if the user asked for one.
    pub fn start(greeter: bool, display: &str) -> Option<Self> {
        Self::start_with(Setup {
            enabled: std::env::var_os(ENABLE_ENV),
            greeter,
            exe_dir: crate::runtime::current_exe_dir(),
            path_var: std::env::var_os("PATH"),
            runtime_dir: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
            display,
        })
    }

    fn start_with(setup: Setup<'_>) -> Option<Self> {
        if setup.greeter || setup.enabled.as_deref() != Some(OsStr::new("1")) {
            return None;
        }
        match prepare(&setup) {
            Ok((program, socket)) => Some(Self {
                process: BrokerProcess::start(program, &socket, Instant::now()),
                socket,
                restart_at: None,
            }),
            Err(error) => {
                eprintln!(
                    "tuna-compositor: extension broker: {error}; the shell runs extensions itself"
                );
                None
            }
        }
    }

    /// The socket shells connect to ([`RECONNECT_SOCKET_ENV`]).
    pub fn socket(&self) -> &str {
        &self.socket
    }

    /// Notice an exit and restart the broker when due. Never blocks.
    pub fn poll(&mut self, now: Instant) {
        self.restart_at = match self.process.poll(now) {
            BrokerStatus::Restarting { at } => Some(at),
            BrokerStatus::Running | BrokerStatus::Unavailable => None,
        };
    }

    /// When [`Self::poll`] must run again even if nothing else happens.
    pub fn restart_at(&self) -> Option<Instant> {
        self.restart_at
    }
}

/// The broker's binary and the socket it is to listen on.
fn prepare(setup: &Setup<'_>) -> io::Result<(PathBuf, String)> {
    let program = resolve(setup.exe_dir.as_deref(), setup.path_var.as_deref())
        .ok_or_else(|| io::Error::other(format!("{BINARY} is not installed")))?;
    let runtime = setup
        .runtime_dir
        .as_deref()
        .filter(|dir| dir.is_absolute())
        .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is not an absolute path"))?;
    if setup.display.is_empty() || setup.display.contains('/') {
        return Err(io::Error::other("the Wayland display is not a plain name"));
    }
    let directory = runtime.join(format!("{BINARY}-{}", setup.display));
    private_directory(&directory)?;
    let socket = directory
        .join("shell.sock")
        .into_os_string()
        .into_string()
        .map_err(|_| io::Error::other("XDG_RUNTIME_DIR is not UTF-8"))?;
    Ok((program, socket))
}

/// The broker beside this binary, or else on `PATH`.
fn resolve(exe_dir: Option<&Path>, path_var: Option<&OsStr>) -> Option<PathBuf> {
    exe_dir
        .and_then(|dir| sibling_binary(dir, BINARY))
        .or_else(|| std::env::split_paths(path_var?).find_map(|dir| sibling_binary(&dir, BINARY)))
}

/// Create `directory` for this user alone, or accept one that already is:
/// a real directory (no symlink) of theirs that no one else may enter.
fn private_directory(directory: &Path) -> io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(directory) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let metadata = std::fs::symlink_metadata(directory)?;
    check_private(
        metadata.is_dir(),
        metadata.uid(),
        metadata.mode(),
        rustix::process::geteuid().as_raw(),
    )
    .map_err(|problem| io::Error::other(format!("{} {problem}", directory.display())))
}

fn check_private(is_dir: bool, owner: u32, mode: u32, user: u32) -> Result<(), &'static str> {
    if !is_dir {
        Err("is not a real directory")
    } else if owner != user {
        Err("is not owned by this user")
    } else if mode & 0o077 != 0 {
        Err("is open to other users")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::time::Duration;

    /// A runtime dir and a dir holding a "broker" that waits to be killed.
    fn dirs() -> (tempfile::TempDir, tempfile::TempDir) {
        let (runtime, bin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::os::unix::fs::symlink("/bin/cat", bin.path().join(BINARY)).unwrap();
        (runtime, bin)
    }

    fn setup<'a>(runtime: &Path, bin: &Path) -> Setup<'a> {
        Setup {
            enabled: Some("1".into()),
            greeter: false,
            exe_dir: Some(bin.to_owned()),
            path_var: None,
            runtime_dir: Some(runtime.to_owned()),
            display: "wayland-7",
        }
    }

    fn entries(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn extension_broker_is_off_without_the_switch_and_for_the_greeter() {
        let (runtime, bin) = dirs();
        for enabled in [None, Some(""), Some("0"), Some("yes")] {
            let started = ExtensionBroker::start_with(Setup {
                enabled: enabled.map(Into::into),
                ..setup(runtime.path(), bin.path())
            });
            assert!(started.is_none(), "{enabled:?}");
        }
        let greeter = ExtensionBroker::start_with(Setup {
            greeter: true,
            ..setup(runtime.path(), bin.path())
        });
        assert!(greeter.is_none());
        assert_eq!(entries(runtime.path()), 0, "nothing is prepared either");
    }

    #[test]
    fn extension_broker_gets_a_private_directory_named_after_the_display() {
        let (runtime, bin) = dirs();
        let directory = runtime.path().join("tuna-extension-broker-wayland-7");
        // The second session finds the first one's directory.
        for _ in 0..2 {
            let broker = ExtensionBroker::start_with(setup(runtime.path(), bin.path())).unwrap();
            assert_eq!(Path::new(broker.socket()), directory.join("shell.sock"));
            let mode = std::fs::symlink_metadata(&directory).unwrap().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn extension_broker_refuses_a_directory_that_is_not_private() {
        let (runtime, bin) = dirs();
        let directory = runtime.path().join("tuna-extension-broker-wayland-7");
        let start = || ExtensionBroker::start_with(setup(runtime.path(), bin.path()));

        let target = tempfile::tempdir().unwrap();
        symlink(target.path(), &directory).unwrap();
        assert!(start().is_none(), "a symlink");
        assert_eq!(entries(target.path()), 0);
        std::fs::remove_file(&directory).unwrap();

        std::fs::create_dir(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(start().is_none(), "open to others");

        assert!(check_private(true, 1000, 0o40700, 1000).is_ok());
        assert!(check_private(true, 1001, 0o40700, 1000).is_err());
    }

    #[test]
    fn extension_broker_resolves_beside_the_compositor_then_on_path() {
        let (exe, path) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let find = || resolve(Some(exe.path()), Some(path.path().as_os_str()));
        assert_eq!(find(), None);
        std::fs::write(path.path().join(BINARY), "").unwrap();
        assert_eq!(find(), Some(path.path().join(BINARY)));
        std::fs::write(exe.path().join(BINARY), "").unwrap();
        assert_eq!(find(), Some(exe.path().join(BINARY)));

        let runtime = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        let missing = ExtensionBroker::start_with(setup(runtime.path(), empty.path()));
        assert!(missing.is_none(), "the shell keeps its own broker");
    }

    #[test]
    fn a_crashed_extension_broker_says_when_it_restarts() {
        let runtime = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        // Not executable: every start fails.
        std::fs::write(bin.path().join(BINARY), "").unwrap();
        let mut broker = ExtensionBroker::start_with(setup(runtime.path(), bin.path())).unwrap();
        let now = Instant::now();
        broker.poll(now);
        let at = broker.restart_at().expect("a restart is pending");
        assert!(at <= now + Duration::from_secs(1));
        let mut now = at;
        for _ in 0..3 {
            broker.poll(now);
            now += Duration::from_secs(5);
        }
        broker.poll(now);
        assert_eq!(broker.restart_at(), None, "the budget is spent");
    }
}
