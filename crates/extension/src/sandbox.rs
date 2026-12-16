//! The OS sandbox for launched extensions (docs/extensions.md,
//! "Sandbox").
//!
//! * **Landlock** is applied between `fork` and `exec`, so the rules
//!   survive the exec and no setuid helper is needed. The default is
//!   read-only system directories, a private read-write directory, and
//!   no TCP bind or connect; the manifest's `[sandbox]` adds to that.
//!   A kernel without Landlock (or without the TCP rules, ABI < 4)
//!   degrades: the extension runs and [`Status`] says what is missing.
//! * **cgroups**: a transient `app-tuna-ext-<id>-<n>.scope` in the user
//!   manager bounds memory, CPU and tasks, when one is running.
//! * **D-Bus**: `dbus-talk` names are enforced by an `xdg-dbus-proxy`
//!   filter on a per-extension socket.

use std::ffi::{CString, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::manifest::Manifest;

const SYS_CREATE_RULESET: libc::c_long = 444;
const SYS_ADD_RULE: libc::c_long = 445;
const SYS_RESTRICT_SELF: libc::c_long = 446;
const CREATE_VERSION: u32 = 1;

const FS_EXECUTE: u64 = 1 << 0;
const FS_WRITE_FILE: u64 = 1 << 1;
const FS_READ_FILE: u64 = 1 << 2;
const FS_READ_DIR: u64 = 1 << 3;
const FS_TRUNCATE: u64 = 1 << 14;
const FS_IOCTL_DEV: u64 = 1 << 15;
const NET_CONNECT_TCP: u64 = 1 << 1;
const NET_BIND_TCP: u64 = 1 << 0;
const RULE_PATH: libc::c_int = 1;
const RULE_NET: libc::c_int = 2;

/// Directories every extension may read.
const SYSTEM_READ: &[&str] = &[
    "/usr", "/lib", "/lib64", "/bin", "/sbin", "/etc", "/opt", "/proc", "/sys", "/dev",
    "/run/systemd",
];
/// Device files an extension may write.
const DEV_WRITE: &[&str] = &["/dev/null"];

/// Memory ceiling of an extension's cgroup scope.
pub const MEMORY_MAX: &str = "512M";
/// CPU ceiling of the scope.
pub const CPU_QUOTA: &str = "100%";
/// Task ceiling of the scope.
pub const TASKS_MAX: u32 = 64;

/// What containment an extension launched with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Status {
    /// Filesystem rules are in force.
    pub filesystem: bool,
    /// TCP bind/connect rules are in force.
    pub network: bool,
    /// Running in a transient systemd scope.
    pub cgroup: bool,
}

impl Status {
    /// Nothing is enforced.
    pub fn none(&self) -> bool {
        !self.filesystem && !self.network && !self.cgroup
    }

    /// One line for the Extensions window.
    pub fn describe(&self) -> String {
        if self.none() {
            return "not sandboxed".into();
        }
        let mut parts = Vec::new();
        parts.push(if self.filesystem {
            "filesystem confined"
        } else {
            "filesystem not confined"
        });
        parts.push(if self.network {
            "network denied"
        } else {
            "network not confined"
        });
        if self.cgroup {
            parts.push("resource-limited scope");
        }
        parts.join(", ")
    }
}

/// The Landlock ABI the kernel speaks, 0 when absent or disabled.
pub fn landlock_abi() -> u32 {
    // SAFETY: a version query takes no pointer.
    let v = unsafe {
        libc::syscall(
            SYS_CREATE_RULESET,
            std::ptr::null::<libc::c_void>(),
            0usize,
            CREATE_VERSION,
        )
    };
    u32::try_from(v).unwrap_or(0)
}

fn fs_handled(abi: u32) -> u64 {
    let mut m = (1u64 << 13) - 1; // bits 0..=12
    if abi >= 2 {
        m |= 1 << 13;
    }
    if abi >= 3 {
        m |= FS_TRUNCATE;
    }
    if abi >= 5 {
        m |= FS_IOCTL_DEV;
    }
    m
}

/// One resolved path rule.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PathRule {
    path: CString,
    write: bool,
}

/// A fully resolved plan, built before `fork` so the child allocates
/// nothing.
#[derive(Debug, Clone)]
pub struct Plan {
    abi: u32,
    paths: Vec<PathRule>,
    ports: Vec<u16>,
    pub status: Status,
}

/// Expand `~/` and `$XDG_RUNTIME_DIR/`.
pub fn expand(entry: &str, lookup: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(rest) = entry.strip_prefix("~/") {
        return Some(PathBuf::from(lookup("HOME")?).join(rest));
    }
    if let Some(rest) = entry.strip_prefix("$XDG_RUNTIME_DIR/") {
        return Some(PathBuf::from(lookup("XDG_RUNTIME_DIR")?).join(rest));
    }
    Some(PathBuf::from(entry))
}

/// The extension's private read-write directories: runtime and cache.
pub fn private_dirs(
    manifest: &Manifest,
    lookup: &dyn Fn(&str) -> Option<OsString>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(rt) = lookup("XDG_RUNTIME_DIR") {
        dirs.push(
            PathBuf::from(rt)
                .join("tuna/extensions")
                .join(&manifest.id),
        );
    }
    let cache = lookup("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| lookup("HOME").map(|h| PathBuf::from(h).join(".cache")));
    if let Some(cache) = cache {
        dirs.push(cache.join("tuna/extensions").join(&manifest.id));
    }
    dirs
}

/// Resolve the rules for `manifest`. Creates the private directories.
/// `scoped` adds what `systemd-run` reads before it execs the extension.
pub fn plan(
    manifest: &Manifest,
    lookup: &dyn Fn(&str) -> Option<OsString>,
    scoped: bool,
) -> Plan {
    let abi = landlock_abi();
    let mut paths = Vec::new();
    let mut add = |p: &Path, write: bool| {
        if let Ok(c) = CString::new(p.as_os_str().as_bytes()) {
            paths.push(PathRule { path: c, write });
        }
    };
    for p in SYSTEM_READ {
        add(Path::new(p), false);
    }
    for p in DEV_WRITE {
        add(Path::new(p), true);
    }
    add(&manifest.exec, false);
    for dir in private_dirs(manifest, lookup) {
        if std::fs::create_dir_all(&dir).is_ok() {
            add(&dir, true);
        }
    }
    if scoped {
        if let Some(rt) = lookup("XDG_RUNTIME_DIR") {
            add(&PathBuf::from(rt).join("systemd"), false);
        }
    }
    for e in &manifest.sandbox.fs_read {
        if let Some(p) = expand(e, lookup) {
            add(&p, false);
        }
    }
    for e in &manifest.sandbox.fs_write {
        if let Some(p) = expand(e, lookup) {
            add(&p, true);
        }
    }
    Plan {
        abi,
        paths,
        ports: manifest.sandbox.connect_ports(),
        status: Status {
            filesystem: abi >= 1,
            network: abi >= 4,
            cgroup: false,
        },
    }
}

#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
}

#[repr(C, packed)]
struct PathBeneath {
    allowed_access: u64,
    parent_fd: i32,
}

#[repr(C)]
struct NetPort {
    allowed_access: u64,
    port: u64,
}

impl Plan {
    /// Apply the rules to the calling process. Meant for `pre_exec`:
    /// it allocates nothing. Without Landlock it does nothing.
    pub fn enforce(&self) -> io::Result<()> {
        if self.abi < 1 {
            return Ok(());
        }
        let handled_fs = fs_handled(self.abi);
        let handled_net = if self.abi >= 4 {
            NET_CONNECT_TCP | NET_BIND_TCP
        } else {
            0
        };
        let attr = RulesetAttr {
            handled_access_fs: handled_fs,
            handled_access_net: handled_net,
        };
        let size = if self.abi >= 4 { 16usize } else { 8 };
        // SAFETY: `attr` outlives the call and `size` is within it.
        let fd = unsafe {
            libc::syscall(
                SYS_CREATE_RULESET,
                &attr as *const RulesetAttr,
                size,
                0u32,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let ruleset = fd as libc::c_int;
        let result = self.fill_and_restrict(ruleset, handled_fs);
        // SAFETY: closing the descriptor we just created.
        unsafe { libc::close(ruleset) };
        result
    }

    fn fill_and_restrict(&self, ruleset: libc::c_int, handled_fs: u64) -> io::Result<()> {
        let read = (FS_EXECUTE | FS_READ_FILE | FS_READ_DIR) & handled_fs;
        let file_ok = FS_EXECUTE | FS_WRITE_FILE | FS_READ_FILE | FS_TRUNCATE | FS_IOCTL_DEV;
        for rule in &self.paths {
            // SAFETY: a valid NUL-terminated path.
            let fd = unsafe {
                libc::open(
                    rule.path.as_ptr(),
                    libc::O_PATH | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                continue; // absent paths grant nothing
            }
            let mut access = if rule.write { handled_fs } else { read };
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: `fd` is open and `st` is writable.
            if unsafe { libc::fstat(fd, &mut st) } == 0
                && (st.st_mode & libc::S_IFMT) != libc::S_IFDIR
            {
                access &= file_ok;
            }
            let beneath = PathBeneath {
                allowed_access: access,
                parent_fd: fd,
            };
            // SAFETY: `beneath` is a valid rule for RULE_PATH.
            let r = unsafe {
                libc::syscall(
                    SYS_ADD_RULE,
                    ruleset,
                    RULE_PATH,
                    &beneath as *const PathBeneath,
                    0u32,
                )
            };
            let err = io::Error::last_os_error();
            // SAFETY: closing our own descriptor.
            unsafe { libc::close(fd) };
            if r < 0 {
                return Err(err);
            }
        }
        if self.abi >= 4 {
            for port in &self.ports {
                let rule = NetPort {
                    allowed_access: NET_CONNECT_TCP,
                    port: u64::from(*port),
                };
                // SAFETY: `rule` is a valid rule for RULE_NET.
                let r = unsafe {
                    libc::syscall(SYS_ADD_RULE, ruleset, RULE_NET, &rule as *const NetPort, 0u32)
                };
                if r < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        // SAFETY: plain prctl/syscall calls with no pointers.
        unsafe {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::syscall(SYS_RESTRICT_SELF, ruleset, 0u32) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// Whether a systemd user manager is reachable.
pub fn user_manager_available(lookup: &dyn Fn(&str) -> Option<OsString>) -> bool {
    lookup("XDG_RUNTIME_DIR")
        .map(|rt| Path::new(&rt).join("systemd/private").exists())
        .unwrap_or(false)
        && Path::new("/usr/bin/systemd-run").exists()
}

/// `systemd-run` arguments that put the command in a transient scope.
pub fn scope_args(manifest: &Manifest, n: u64) -> Vec<OsString> {
    let id: String = manifest
        .id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' })
        .collect();
    let mut args: Vec<OsString> = vec![
        "--user".into(),
        "--scope".into(),
        "--quiet".into(),
        "--collect".into(),
        format!("--unit=app-tuna-ext-{id}-{n}.scope").into(),
    ];
    for prop in [
        format!("MemoryMax={MEMORY_MAX}"),
        "MemorySwapMax=0".into(),
        format!("CPUQuota={CPU_QUOTA}"),
        format!("TasksMax={TASKS_MAX}"),
    ] {
        args.push("-p".into());
        args.push(prop.into());
    }
    args.push("--".into());
    args
}

/// `xdg-dbus-proxy` arguments filtering to `manifest`'s `dbus-talk`.
pub fn dbus_proxy_args(manifest: &Manifest, bus: &str, socket: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![bus.into(), socket.into(), "--filter".into()];
    for name in &manifest.sandbox.dbus_talk {
        args.push(format!("--talk={name}").into());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(sandbox: &str) -> Manifest {
        let text = format!(
            "id = \"org.t.A\"\nname = \"A\"\nexec = \"/bin/a\"\napi = 1\n{sandbox}"
        );
        Manifest::parse(&text, Path::new("/t/org.t.A.toml"), true).unwrap()
    }

    #[test]
    fn expands_home_and_runtime() {
        let lookup = |k: &str| -> Option<OsString> { match k {
            "HOME" => Some("/home/u".into()),
            "XDG_RUNTIME_DIR" => Some("/run/user/1".into()),
            _ => None,
        } };
        assert_eq!(expand("~/x", &lookup), Some("/home/u/x".into()));
        assert_eq!(
            expand("$XDG_RUNTIME_DIR/bus", &lookup),
            Some("/run/user/1/bus".into())
        );
        assert_eq!(expand("/etc/x", &|_| None), Some("/etc/x".into()));
        assert_eq!(expand("~/x", &|_| None), None);
    }

    #[test]
    fn scope_is_named_and_bounded() {
        let args = scope_args(&manifest(""), 3);
        let text: Vec<String> = args.iter().map(|a| a.to_string_lossy().into()).collect();
        assert!(text.contains(&"--unit=app-tuna-ext-org.t.A-3.scope".to_string()));
        assert!(text.contains(&"MemoryMax=512M".to_string()));
        assert_eq!(text.last().unwrap(), "--");
    }

    #[test]
    fn proxy_filters_to_declared_names() {
        let m = manifest("[sandbox]\ndbus-talk = [\"org.freedesktop.UPower\"]\n");
        let args = dbus_proxy_args(&m, "unix:path=/b", Path::new("/s"));
        assert!(args.contains(&OsString::from("--talk=org.freedesktop.UPower")));
        assert!(args.contains(&OsString::from("--filter")));
    }

    #[test]
    fn status_reports_unsandboxed() {
        assert_eq!(Status::default().describe(), "not sandboxed");
        let s = Status {
            filesystem: true,
            network: true,
            cgroup: false,
        };
        assert!(s.describe().contains("network denied"));
    }
}
