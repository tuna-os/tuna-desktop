//! Launching extensions and the crash/restart budget (ADR 0012,
//! "Crash and restart budget"; ADR 0003's finite-restart policy).
//!
//! Each extension runs as its own process. Its standard input is one
//! end of a fresh `socketpair`, so the connection is the shell's own
//! inherited descriptor: nothing listens on a path, and no other
//! process can claim to be the extension. The environment is rebuilt
//! from an allowlist: no `WAYLAND_DISPLAY`, `DISPLAY`, shell control
//! socket or compositor variables, so an extension has no display
//! connection and draws only through the broker. Resource limits are
//! applied right after spawn (no core dumps, bounded descriptors and
//! address space).

use std::ffi::OsString;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::manifest::Manifest;
use crate::sandbox::{self, Status};
use crate::API_VERSION;

/// Restarts allowed inside [`WINDOW`] before the extension is turned
/// off for the session.
pub const MAX_RESTARTS: usize = 3;
pub const WINDOW: Duration = Duration::from_secs(60);
/// Delay before the n-th restart in the window (ADR 0012: 1, 2, 4 s).
pub const BACKOFF: [Duration; MAX_RESTARTS] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
/// Address-space ceiling for an extension process.
pub const MAX_ADDRESS_SPACE: u64 = 2 * 1024 * 1024 * 1024;
/// Open-descriptor ceiling.
pub const MAX_FILES: u64 = 256;

/// Environment variables an extension inherits, when set.
pub const PASSED_ENV: [&str; 15] = [
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_MESSAGES",
    "TZ",
    "XDG_RUNTIME_DIR",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_DIRS",
    "DBUS_SESSION_BUS_ADDRESS",
    // The session's settings backend, so an extension reads the same
    // dconf/keyfile store as the shell. Without it a test or proof that
    // isolates GSettings in a keyfile sees the extension reading the
    // user's dconf defaults instead.
    "GSETTINGS_BACKEND",
];

/// What to do after a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    RestartAfter(Duration),
    /// The budget is spent: off for the session, with a notice.
    Disable,
}

/// Failures in the last [`WINDOW`].
#[derive(Debug, Default, Clone)]
pub struct RestartBudget {
    failures: Vec<Instant>,
}

impl RestartBudget {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one failure at `now`.
    pub fn failed(&mut self, now: Instant) -> Decision {
        self.failures
            .retain(|t| now.saturating_duration_since(*t) < WINDOW);
        self.failures.push(now);
        let n = self.failures.len();
        if n > MAX_RESTARTS {
            Decision::Disable
        } else {
            Decision::RestartAfter(BACKOFF[n - 1])
        }
    }

    /// A manual restart from the Extensions window starts afresh.
    pub fn reset(&mut self) {
        self.failures.clear();
    }
}

/// The environment for an extension: [`PASSED_ENV`] from `lookup`,
/// a fixed `PATH`, and the extension's own id and API version.
pub fn environment(
    manifest: &Manifest,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = PASSED_ENV
        .iter()
        .filter_map(|k| lookup(k).map(|v| (OsString::from(k), v)))
        .collect();
    env.push(("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()));
    env.push(("TUNA_EXTENSION_ID".into(), manifest.id.clone().into()));
    env.push(("TUNA_EXTENSION_API".into(), API_VERSION.to_string().into()));
    env
}

/// A launched extension and the shell's end of its connection.
pub struct Launched {
    pub child: Child,
    pub socket: UnixStream,
    /// What containment is in force; "not sandboxed" when none.
    pub sandbox: Status,
    /// The `xdg-dbus-proxy` serving `dbus-talk`, killed on drop.
    pub proxy: Option<ProxyGuard>,
}

/// Kills and reaps the D-Bus proxy when the extension's launch ends.
pub struct ProxyGuard(Child);

impl Drop for ProxyGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

static LAUNCHES: AtomicU64 = AtomicU64::new(0);

/// Start the bus filter for `manifest`'s `dbus-talk` and wait for its
/// socket. Fails closed: with no proxy the extension would get the
/// whole bus.
fn start_proxy(
    manifest: &Manifest,
    lookup: &dyn Fn(&str) -> Option<OsString>,
) -> io::Result<(ProxyGuard, PathBuf)> {
    let other = |m: String| io::Error::new(io::ErrorKind::Other, m);
    let dir = sandbox::private_dirs(manifest, lookup)
        .into_iter()
        .next()
        .ok_or_else(|| other("dbus-talk needs XDG_RUNTIME_DIR".into()))?;
    std::fs::create_dir_all(&dir)?;
    let socket = dir.join("bus");
    let _ = std::fs::remove_file(&socket);
    let bus = match lookup("DBUS_SESSION_BUS_ADDRESS") {
        Some(a) => a.to_string_lossy().into_owned(),
        None => format!(
            "unix:path={}/bus",
            lookup("XDG_RUNTIME_DIR")
                .ok_or_else(|| other("no session bus".into()))?
                .to_string_lossy()
        ),
    };
    let mut command = Command::new("xdg-dbus-proxy");
    command
        .args(sandbox::dbus_proxy_args(manifest, &bus, &socket))
        .stdin(Stdio::null());
    // SAFETY: only an async-signal-safe prctl between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let guard = ProxyGuard(command.spawn()?);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !socket.exists() {
        if Instant::now() >= deadline {
            return Err(other("xdg-dbus-proxy did not create its socket".into()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok((guard, socket))
}

/// Spawn `manifest`'s binary with a fresh socket pair on its standard
/// input, sandboxed ([`crate::sandbox`]). Standard output and error go
/// to the shell's (the journal).
pub fn launch(manifest: &Manifest) -> io::Result<Launched> {
    let lookup = |k: &str| std::env::var_os(k);
    let (ours, theirs) = UnixStream::pair()?;
    let scoped = sandbox::user_manager_available(&lookup);
    let plan = sandbox::plan(manifest, &lookup, scoped);
    let mut env = environment(manifest, lookup);
    let proxy = if manifest.sandbox.dbus_talk.is_empty() {
        None
    } else {
        let (guard, socket) = start_proxy(manifest, &lookup)?;
        env.retain(|(k, _)| k != "DBUS_SESSION_BUS_ADDRESS");
        let mut addr = OsString::from("unix:path=");
        addr.push(socket);
        env.push(("DBUS_SESSION_BUS_ADDRESS".into(), addr));
        Some(guard)
    };
    let exec: &Path = &manifest.exec;
    let mut command = if scoped {
        let mut c = Command::new("systemd-run");
        c.args(sandbox::scope_args(
            manifest,
            LAUNCHES.fetch_add(1, Ordering::Relaxed),
        ))
        .arg(exec);
        c
    } else {
        Command::new(exec)
    };
    command
        .env_clear()
        .envs(env)
        .current_dir("/")
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let enforce = plan.clone();
    // SAFETY: `enforce` allocates nothing and uses only syscalls.
    unsafe {
        command.pre_exec(move || enforce.enforce());
    }
    let child = command.spawn()?;
    limit(&child, scoped);
    let mut status = plan.status;
    status.cgroup = scoped;
    Ok(Launched {
        child,
        socket: ours,
        sandbox: status,
        proxy,
    })
}

/// Apply the resource limits to a just-spawned child. Best effort: a
/// kernel that refuses leaves the defaults, and the broker's quotas
/// still bound what reaches the shell.
fn limit(child: &Child, scoped: bool) {
    use rustix::process::{prlimit, Pid, Resource, Rlimit};
    let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) else {
        return;
    };
    let set = |resource, max: u64| {
        let _ = prlimit(
            Some(pid),
            resource,
            Rlimit {
                current: Some(max),
                maximum: Some(max),
            },
        );
    };
    set(Resource::Core, 0);
    set(Resource::Nofile, MAX_FILES);
    // The scope's MemoryMax bounds memory; address space is a poor proxy.
    if !scoped {
        set(Resource::As, MAX_ADDRESS_SPACE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn three_restarts_with_backoff_then_disable() {
        let mut budget = RestartBudget::new();
        let t = Instant::now();
        assert_eq!(
            budget.failed(t),
            Decision::RestartAfter(Duration::from_secs(1))
        );
        assert_eq!(
            budget.failed(t),
            Decision::RestartAfter(Duration::from_secs(2))
        );
        assert_eq!(
            budget.failed(t),
            Decision::RestartAfter(Duration::from_secs(4))
        );
        assert_eq!(budget.failed(t), Decision::Disable);
    }

    #[test]
    fn failures_age_out_of_the_window() {
        let mut budget = RestartBudget::new();
        let t = Instant::now();
        for _ in 0..3 {
            budget.failed(t);
        }
        assert_eq!(
            budget.failed(t + WINDOW + Duration::from_secs(1)),
            Decision::RestartAfter(Duration::from_secs(1))
        );
        budget.reset();
        assert_eq!(
            budget.failed(t),
            Decision::RestartAfter(Duration::from_secs(1))
        );
    }

    fn manifest() -> Manifest {
        Manifest::parse(
            "id = \"org.example.Env\"\nname = \"Env\"\nexec = \"/bin/sh\"\napi = 1\n",
            &PathBuf::from("/x/org.example.Env.toml"),
            true,
        )
        .unwrap()
    }

    #[test]
    fn environment_drops_display_and_control_variables() {
        let host = |k: &str| -> Option<OsString> {
            match k {
                "HOME" => Some("/home/u".into()),
                "DBUS_SESSION_BUS_ADDRESS" => Some("unix:path=/run/user/1000/bus".into()),
                "GSETTINGS_BACKEND" => Some("keyfile".into()),
                "WAYLAND_DISPLAY" | "DISPLAY" | "TUNA_SHELL_CONTROL_SOCKET" | "LD_PRELOAD" => {
                    Some("leak".into())
                }
                _ => None,
            }
        };
        let env = environment(&manifest(), host);
        let keys: Vec<String> = env
            .iter()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for forbidden in [
            "WAYLAND_DISPLAY",
            "DISPLAY",
            "TUNA_SHELL_CONTROL_SOCKET",
            "LD_PRELOAD",
        ] {
            assert!(!keys.contains(&forbidden.to_string()), "{forbidden} leaked");
        }
        assert!(keys.contains(&"HOME".to_string()));
        assert!(keys.contains(&"GSETTINGS_BACKEND".to_string()));
        assert!(keys.contains(&"TUNA_EXTENSION_ID".to_string()));
    }

    #[test]
    fn launched_child_sees_only_the_allowlisted_environment_and_its_socket() {
        // `/bin/sh` reports its environment and whether stdin is a
        // socket, over that socket.
        let mut m = manifest();
        m.exec = PathBuf::from("/bin/sh");
        std::env::set_var("WAYLAND_DISPLAY", "wayland-test-leak");
        let (ours, theirs) = UnixStream::pair().unwrap();
        let mut child = Command::new(&m.exec)
            .arg("-c")
            .arg("env; [ -S /dev/stdin ] && echo STDIN_IS_SOCKET; ulimit -c")
            .env_clear()
            .envs(environment(&m, |k| std::env::var_os(k)))
            .stdin(Stdio::from(OwnedFd::from(theirs.try_clone().unwrap())))
            .stdout(Stdio::from(OwnedFd::from(theirs)))
            .spawn()
            .unwrap();
        child.wait().unwrap();
        let mut out = String::new();
        use std::io::Read;
        ours.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = (&ours).read_to_string(&mut out);
        assert!(!out.contains("wayland-test-leak"), "{out}");
        assert!(out.contains("TUNA_EXTENSION_ID=org.example.Env"), "{out}");
        assert!(out.contains("STDIN_IS_SOCKET"), "{out}");
    }

    #[test]
    fn limits_apply_to_a_launched_child() {
        let mut m = manifest();
        m.exec = PathBuf::from("/bin/sleep");
        let Launched { mut child, .. } = {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let child = Command::new("/bin/sleep")
                .arg("5")
                .stdin(Stdio::from(OwnedFd::from(theirs)))
                .spawn()
                .unwrap();
            limit(&child);
            Launched {
                child,
                socket: ours,
            }
        };
        let limits = std::fs::read_to_string(format!("/proc/{}/limits", child.id())).unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let core = limits
            .lines()
            .find(|l| l.starts_with("Max core file size"))
            .unwrap();
        assert!(core.split_whitespace().nth(4) == Some("0"), "{core}");
        let files = limits
            .lines()
            .find(|l| l.starts_with("Max open files"))
            .unwrap();
        assert!(files.contains(&MAX_FILES.to_string()), "{files}");
    }
}
