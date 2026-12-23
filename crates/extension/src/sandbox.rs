//! The OS sandbox for launched extensions (docs/extensions.md,
//! "Sandbox").
//!
//! * **Landlock** is applied between `fork` and `exec`, so the rules
//!   survive the exec and no setuid helper is needed. The default is
//!   read-only system directories, a private read-write directory, and
//!   no TCP bind or connect; the manifest's `[sandbox]` adds to that.
//!   A kernel without Landlock (or without the TCP rules, ABI < 4)
//!   degrades: the extension runs and [`Status`] says what is missing.
//!
//! Unix-socket connects (the session bus, a daemon's local socket) are
//! not filtered by Landlock, and there is no D-Bus filter yet. The cgroup
//! scope is the part of whichever process launches the extension: the
//! shell (`app_scope::place_extension` in `crates/shell-host`) or
//! `tuna-extension-broker` ([`crate::scope`]).

use std::ffi::{CString, OsString};
use std::io;
use std::os::fd::AsRawFd;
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
];
/// Device files an extension may write.
const DEV_WRITE: &[&str] = &["/dev/null"];

/// What containment an extension launched with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Status {
    /// Filesystem rules are in force.
    pub filesystem: bool,
    /// TCP bind/connect rules are in force.
    pub network: bool,
}

impl Status {
    /// Nothing is enforced.
    pub fn none(&self) -> bool {
        !self.filesystem && !self.network
    }

    /// One line for the Extensions window.
    pub fn describe(&self) -> String {
        if self.none() {
            return "not sandboxed".into();
        }
        let parts = [
            if self.filesystem {
                "filesystem confined"
            } else {
                "filesystem not confined"
            },
            if self.network {
                "network denied"
            } else {
                "network not confined"
            },
        ];
        parts.join(", ")
    }
}

/// One raw syscall; the only `unsafe` in the sandbox. Pointer
/// arguments are passed as addresses and must outlive the call.
fn sys(nr: libc::c_long, a: usize, b: usize, c: usize, d: usize) -> libc::c_long {
    // SAFETY: callers pass an address of a live value or a plain integer.
    // All six argument registers are set: `landlock_add_rule` reads a
    // fourth (flags) and `prctl` checks its unused ones are zero.
    unsafe { libc::syscall(nr, a, b, c, d, 0usize, 0usize) }
}

/// The Landlock ABI the kernel speaks, 0 when absent or disabled.
pub fn landlock_abi() -> u32 {
    u32::try_from(sys(SYS_CREATE_RULESET, 0, 0, CREATE_VERSION as usize, 0)).unwrap_or(0)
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
        dirs.push(PathBuf::from(rt).join("tuna/extensions").join(&manifest.id));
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
/// Without `[sandbox]`, returns an inert plan reporting "not sandboxed".
pub fn plan(manifest: &Manifest, lookup: &dyn Fn(&str) -> Option<OsString>) -> Plan {
    let Some(spec) = &manifest.sandbox else {
        return Plan {
            abi: 0,
            paths: Vec::new(),
            ports: Vec::new(),
            status: Status::default(),
        };
    };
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
    for e in &spec.fs_read {
        if let Some(p) = expand(e, lookup) {
            add(&p, false);
        }
    }
    for e in &spec.fs_write {
        if let Some(p) = expand(e, lookup) {
            add(&p, true);
        }
    }
    Plan {
        abi,
        paths,
        ports: spec.connect_ports(),
        status: Status {
            filesystem: abi >= 1,
            network: abi >= 4,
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
        let fd = sys(
            SYS_CREATE_RULESET,
            &attr as *const RulesetAttr as usize,
            size,
            0,
            0,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let result = self.fill_and_restrict(fd as i32, handled_fs);
        sys(libc::SYS_close, fd as usize, 0, 0, 0);
        result
    }

    fn fill_and_restrict(&self, ruleset: i32, handled_fs: u64) -> io::Result<()> {
        let read = (FS_EXECUTE | FS_READ_FILE | FS_READ_DIR) & handled_fs;
        let file_ok = FS_EXECUTE | FS_WRITE_FILE | FS_READ_FILE | FS_TRUNCATE | FS_IOCTL_DEV;
        for rule in &self.paths {
            let Ok(fd) = rustix::fs::open(
                rule.path.as_c_str(),
                rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            ) else {
                continue; // absent paths grant nothing
            };
            let mut access = if rule.write { handled_fs } else { read };
            if let Ok(st) = rustix::fs::fstat(&fd) {
                if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                    access &= file_ok;
                }
            }
            let beneath = PathBeneath {
                allowed_access: access,
                parent_fd: fd.as_raw_fd(),
            };
            let r = sys(
                SYS_ADD_RULE,
                ruleset as usize,
                RULE_PATH as usize,
                &beneath as *const PathBeneath as usize,
                0,
            );
            if r < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if self.abi >= 4 {
            for port in &self.ports {
                let rule = NetPort {
                    allowed_access: NET_CONNECT_TCP,
                    port: u64::from(*port),
                };
                let r = sys(
                    SYS_ADD_RULE,
                    ruleset as usize,
                    RULE_NET as usize,
                    &rule as *const NetPort as usize,
                    0,
                );
                if r < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        if sys(libc::SYS_prctl, libc::PR_SET_NO_NEW_PRIVS as usize, 1, 0, 0) != 0 {
            return Err(io::Error::last_os_error());
        }
        if sys(SYS_RESTRICT_SELF, ruleset as usize, 0, 0, 0) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(sandbox: &str) -> Manifest {
        let text = format!("id = \"org.t.A\"\nname = \"A\"\nexec = \"/bin/a\"\napi = 1\n{sandbox}");
        Manifest::parse(&text, Path::new("/t/org.t.A.toml"), true).unwrap()
    }

    #[test]
    fn expands_home_and_runtime() {
        let lookup = |k: &str| -> Option<OsString> {
            match k {
                "HOME" => Some("/home/u".into()),
                "XDG_RUNTIME_DIR" => Some("/run/user/1".into()),
                _ => None,
            }
        };
        assert_eq!(expand("~/x", &lookup), Some("/home/u/x".into()));
        assert_eq!(
            expand("$XDG_RUNTIME_DIR/bus", &lookup),
            Some("/run/user/1/bus".into())
        );
        assert_eq!(expand("/etc/x", &|_| None), Some("/etc/x".into()));
        assert_eq!(expand("~/x", &|_| None), None);
    }

    #[test]
    fn plan_collects_ports_and_private_dirs() {
        let base = std::env::temp_dir().join(format!("tuna-sandbox-plan-{}", std::process::id()));
        let (home, rt) = (base.join("home"), base.join("run"));
        let lookup = |k: &str| -> Option<OsString> {
            match k {
                "HOME" => Some(home.clone().into_os_string()),
                "XDG_RUNTIME_DIR" => Some(rt.clone().into_os_string()),
                _ => None,
            }
        };
        let m = manifest("[sandbox]\nnet-connect = [\"127.0.0.1:8384\"]\n");
        let plan = plan(&m, &lookup);
        assert_eq!(plan.ports, vec![8384]);
        let dirs = private_dirs(&m, &lookup);
        assert!(dirs.contains(&rt.join("tuna/extensions/org.t.A")));
        assert!(dirs.contains(&home.join(".cache/tuna/extensions/org.t.A")));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The in-tree manifests ported to declared needs (#1903) validate,
    /// opt in, and ask for no more than their code uses.
    #[test]
    fn ported_in_tree_manifests_declare_their_needs() {
        let base = std::env::temp_dir().join(format!("tuna-sandbox-ported-{}", std::process::id()));
        let (home, rt) = (base.join("home"), base.join("run"));
        let lookup = |k: &str| -> Option<OsString> {
            match k {
                "HOME" => Some(home.clone().into_os_string()),
                "XDG_RUNTIME_DIR" => Some(rt.clone().into_os_string()),
                _ => None,
            }
        };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../share/tuna/extensions");
        let load = |id: &str| {
            let path = dir.join(format!("{id}.toml"));
            Manifest::parse(&std::fs::read_to_string(&path).unwrap(), &path, true).unwrap()
        };
        let grants = |plan: &Plan, path: &Path, write: bool| {
            plan.paths
                .iter()
                .any(|r| r.path.as_bytes() == path.as_os_str().as_bytes() && r.write == write)
        };

        let power = load("org.tuna.extensions.PowerStatus");
        assert!(power.sandbox.as_ref().is_some_and(|s| s.is_empty()));
        assert!(plan(&power, &lookup).ports.is_empty());

        let syncthing = load("org.tuna.extensions.Syncthing");
        assert!(syncthing.sandbox.is_some());
        let p = plan(&syncthing, &lookup);
        assert_eq!(p.ports, vec![8384]);
        assert!(grants(&p, &rt.join("dconf"), true));
        assert!(grants(&p, &home.join(".config/dconf"), false));
        // The API key is never read (#1657), so its directory stays shut.
        assert!(!grants(&p, &home.join(".config/syncthing"), false));

        // Their settings, and D-Bus, which Landlock does not filter.
        for id in ["org.tuna.extensions.Valent", "org.tuna.extensions.BudsLink"] {
            let m = load(id);
            assert!(m.sandbox.is_some(), "{id} declares [sandbox]");
            let p = plan(&m, &lookup);
            assert!(p.ports.is_empty(), "{id}");
            assert!(grants(&p, &rt.join("dconf"), true), "{id}");
            assert!(grants(&p, &home.join(".config/dconf"), false), "{id}");
            for write in [false, true] {
                assert!(!grants(&p, &home, write), "{id}");
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn plan_without_table_is_unsandboxed() {
        let base = std::env::temp_dir().join(format!("tuna-sandbox-none-{}", std::process::id()));
        let (home, rt) = (base.join("home"), base.join("run"));
        let lookup = |k: &str| -> Option<OsString> {
            match k {
                "HOME" => Some(home.clone().into_os_string()),
                "XDG_RUNTIME_DIR" => Some(rt.clone().into_os_string()),
                _ => None,
            }
        };
        let p = plan(&manifest(""), &lookup);
        assert_eq!(p.status, Status::default());
        assert_eq!(p.status.describe(), "not sandboxed");
        assert!(p.paths.is_empty());
        assert!(p.ports.is_empty());
        assert!(p.enforce().is_ok());
        assert!(!base.exists());
    }

    #[test]
    fn status_reports_unsandboxed() {
        assert_eq!(Status::default().describe(), "not sandboxed");
        let s = Status {
            filesystem: true,
            network: true,
        };
        assert!(s.describe().contains("network denied"));
    }
}
