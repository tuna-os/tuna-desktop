//! The D-Bus filter behind `dbus-talk` (docs/extensions.md, "Sandbox").
//!
//! One `xdg-dbus-proxy`, the filter Flatpak uses, runs per launched
//! extension and covers both buses. It listens on two sockets in a
//! private directory and lets through only calls to the declared names;
//! the extension's bus addresses point at those sockets. The proxy runs
//! until its [`BusProxy`] is dropped or the launching process ends.

use std::ffi::OsString;
use std::fs::DirBuilder;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The filter; a package of its own on every distribution.
pub const PROGRAM: &str = "/usr/bin/xdg-dbus-proxy";
/// How long the proxy may take to listen on both sockets.
const READY_TIMEOUT: Duration = Duration::from_secs(2);

/// A running proxy. Dropping it ends the process and removes its sockets.
#[derive(Debug)]
pub struct BusProxy {
    /// The proxy exits when this end closes, so it cannot outlive a
    /// launcher that crashed.
    link: Option<UnixStream>,
    child: Child,
    dir: PathBuf,
}

impl BusProxy {
    /// Start a proxy that lets an extension talk to `names` only, and
    /// wait until it listens. `lookup` reads the launcher's environment.
    pub fn start(names: &[String], lookup: &dyn Fn(&str) -> Option<OsString>) -> io::Result<Self> {
        Self::start_program(PROGRAM, names, lookup)
    }

    fn start_program(
        program: &str,
        names: &[String],
        lookup: &dyn Fn(&str) -> Option<OsString>,
    ) -> io::Result<Self> {
        let set = |key: &str| lookup(key).filter(|value| !value.is_empty());
        let runtime = set("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("dbus-talk needs XDG_RUNTIME_DIR"))?;
        let session =
            set("DBUS_SESSION_BUS_ADDRESS").unwrap_or_else(|| address(&runtime.join("bus")));
        let system = set("DBUS_SYSTEM_BUS_ADDRESS")
            .unwrap_or_else(|| address(Path::new("/run/dbus/system_bus_socket")));
        let (mut link, theirs) = UnixStream::pair()?;
        link.set_read_timeout(Some(READY_TIMEOUT))?;
        let dir = private_dir(&runtime.join("tuna/extension-bus"))?;
        let spawned = Command::new(program)
            .args(arguments(session, system, &dir, names))
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .spawn();
        let child = match spawned {
            Ok(child) => child,
            Err(e) => {
                let _ = std::fs::remove_dir(&dir);
                return Err(io::Error::new(e.kind(), format!("{program}: {e}")));
            }
        };
        let ready = link.read_exact(&mut [0]);
        // From here on dropping it cleans up.
        let proxy = Self {
            link: Some(link),
            child,
            dir,
        };
        ready.map_err(|e| {
            io::Error::new(e.kind(), format!("{program} did not start listening: {e}"))
        })?;
        Ok(proxy)
    }

    /// The filtered sockets, session bus first.
    pub fn sockets(&self) -> [PathBuf; 2] {
        [self.dir.join("session"), self.dir.join("system")]
    }

    /// The bus addresses for the extension's environment.
    pub fn environment(&self) -> [(&'static str, OsString); 2] {
        let [session, system] = self.sockets();
        [
            ("DBUS_SESSION_BUS_ADDRESS", address(&session)),
            ("DBUS_SYSTEM_BUS_ADDRESS", address(&system)),
        ]
    }
}

impl Drop for BusProxy {
    fn drop(&mut self) {
        self.link.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The proxy's arguments: its readiness descriptor, then each bus with
/// its own socket and the same filter.
fn arguments(session: OsString, system: OsString, dir: &Path, names: &[String]) -> Vec<OsString> {
    let mut args = vec!["--fd=0".into()];
    for (bus, socket) in [(session, "session"), (system, "system")] {
        args.push(bus);
        args.push(dir.join(socket).into());
        args.push("--filter".into());
        args.extend(names.iter().map(|name| format!("--talk={name}").into()));
    }
    args
}

/// A D-Bus address for the socket at `path`, escaped as the D-Bus
/// specification asks.
fn address(path: &Path) -> OsString {
    let mut out = String::from("unix:path=");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-_/.\\*".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02x}"));
        }
    }
    out.into()
}

/// Create a fresh directory under `root` that only this user can enter.
/// Its name is short: a socket path holds about 100 bytes, less than an
/// extension id may have.
fn private_dir(root: &Path) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    DirBuilder::new().recursive(true).mode(0o700).create(root)?;
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = root.join(format!("{}-{n}", std::process::id()));
        match DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            // Left behind by a crashed launcher that had this pid.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_buses_get_the_same_filter() {
        let names = ["org.a.B".to_owned(), "org.c.D".to_owned()];
        let args = arguments(
            "unix:path=/s".into(),
            "unix:path=/y".into(),
            Path::new("/d"),
            &names,
        );
        assert_eq!(
            args,
            [
                "--fd=0",
                "unix:path=/s",
                "/d/session",
                "--filter",
                "--talk=org.a.B",
                "--talk=org.c.D",
                "unix:path=/y",
                "/d/system",
                "--filter",
                "--talk=org.a.B",
                "--talk=org.c.D",
            ]
        );
        // No names still filters.
        let args = arguments("s".into(), "y".into(), Path::new("/d"), &[]);
        assert_eq!(args.iter().filter(|a| *a == "--filter").count(), 2);
    }

    #[test]
    fn addresses_are_escaped() {
        assert_eq!(
            address(Path::new("/run/user/1/bus")),
            "unix:path=/run/user/1/bus"
        );
        assert_eq!(address(Path::new("/a b,c;d")), "unix:path=/a%20b%2cc%3bd");
    }

    #[test]
    fn a_missing_or_failing_proxy_is_an_error_and_leaves_nothing_behind() {
        let runtime = tempfile::tempdir().unwrap();
        let lookup =
            |key: &str| (key == "XDG_RUNTIME_DIR").then(|| runtime.path().as_os_str().to_owned());
        for program in ["/nonexistent/xdg-dbus-proxy", "/bin/false"] {
            let error = BusProxy::start_program(program, &[], &lookup).unwrap_err();
            assert!(error.to_string().contains(program), "{error}");
            let root = runtime.path().join("tuna/extension-bus");
            assert_eq!(std::fs::read_dir(root).unwrap().count(), 0, "{program}");
        }
        let error = BusProxy::start_program("/bin/false", &[], &|_| None).unwrap_err();
        assert!(error.to_string().contains("XDG_RUNTIME_DIR"), "{error}");
    }
}
