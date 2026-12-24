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
//! * **D-Bus** is filtered for a manifest that declares `dbus-talk`: its
//!   buses are the sockets of a proxy ([`crate::bus_proxy`]), and Landlock
//!   ABI 9 closes every other Unix socket outside its writable paths.
//!   Below ABI 9 the proxy still runs, but the extension can open the
//!   real bus socket directly. Without the key no Unix-socket connect is
//!   filtered, the session bus included.
//!
//! The cgroup scope is the part of whichever process launches the
//! extension: the shell (`app_scope::place_extension` in
//! `crates/shell-host`) or `tuna-extension-broker` ([`crate::scope`]).

use std::ffi::{CString, OsString};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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
const FS_RESOLVE_UNIX: u64 = 1 << 16;
const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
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

/// What became of the manifest's `dbus-talk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dbus {
    /// Not declared: the buses are not filtered.
    #[default]
    Undeclared,
    /// Only the proxy's sockets can be reached.
    Filtered,
    /// The proxy runs, but this kernel leaves the real sockets open.
    NotEnforced,
}

/// What containment an extension launched with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Status {
    /// Filesystem rules are in force.
    pub filesystem: bool,
    /// TCP bind/connect rules are in force.
    pub network: bool,
    /// The D-Bus filter.
    pub dbus: Dbus,
}

impl Status {
    /// What a kernel speaking `abi` enforces for a `[sandbox]` that
    /// declares `dbus-talk` or not.
    fn new(abi: u32, dbus_talk: bool) -> Self {
        Self {
            filesystem: abi >= 1,
            network: abi >= 4,
            dbus: match dbus_talk {
                false => Dbus::Undeclared,
                true if abi >= 9 => Dbus::Filtered,
                true => Dbus::NotEnforced,
            },
        }
    }

    /// Nothing is enforced and no D-Bus filter runs.
    pub fn none(&self) -> bool {
        !self.filesystem && !self.network && self.dbus == Dbus::Undeclared
    }

    /// One line for the Extensions window.
    pub fn describe(&self) -> String {
        if self.none() {
            return "not sandboxed".into();
        }
        let mut parts = vec![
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
        match self.dbus {
            Dbus::Undeclared => {}
            Dbus::Filtered => parts.push("D-Bus filtered"),
            Dbus::NotEnforced => parts.push("D-Bus filter not enforced by this kernel"),
        }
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

/// The filesystem rights the rules govern. Resolving Unix sockets is one
/// of them only for an extension that declares `dbus-talk`.
fn fs_handled(abi: u32, dbus_talk: bool) -> u64 {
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
    if abi >= 9 && dbus_talk {
        m |= FS_RESOLVE_UNIX;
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
    /// `dbus-talk` is declared, so Unix sockets are closed too.
    dbus_talk: bool,
    /// Sockets it may connect to all the same: its bus proxy's.
    sockets: Vec<CString>,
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
            dbus_talk: false,
            sockets: Vec::new(),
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
        dbus_talk: spec.dbus_talk.is_some(),
        sockets: Vec::new(),
        status: Status::new(abi, spec.dbus_talk.is_some()),
    }
}

#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// The ruleset for `abi`, and how many of its bytes that ABI knows.
fn ruleset(abi: u32, dbus_talk: bool) -> (RulesetAttr, usize) {
    let scoped = abi >= 6 && dbus_talk;
    let attr = RulesetAttr {
        handled_access_fs: fs_handled(abi, dbus_talk),
        handled_access_net: if abi >= 4 {
            NET_CONNECT_TCP | NET_BIND_TCP
        } else {
            0
        },
        scoped: if scoped {
            SCOPE_ABSTRACT_UNIX_SOCKET
        } else {
            0
        },
    };
    let size = match abi {
        _ if scoped => 24,
        4.. => 16,
        _ => 8,
    };
    (attr, size)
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
    /// Let the extension connect to `sockets`, the bus proxy's.
    pub fn allow_sockets(&mut self, sockets: &[PathBuf]) {
        self.sockets.extend(
            sockets
                .iter()
                .filter_map(|p| CString::new(p.as_os_str().as_bytes()).ok()),
        );
    }

    /// Apply the rules to the calling process. Meant for `pre_exec`:
    /// it allocates nothing. Without Landlock it does nothing.
    pub fn enforce(&self) -> io::Result<()> {
        if self.abi < 1 {
            return Ok(());
        }
        let (attr, size) = ruleset(self.abi, self.dbus_talk);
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
        let result = self.fill_and_restrict(fd as i32, attr.handled_access_fs);
        sys(libc::SYS_close, fd as usize, 0, 0, 0);
        result
    }

    fn fill_and_restrict(&self, ruleset: i32, handled_fs: u64) -> io::Result<()> {
        let read = (FS_EXECUTE | FS_READ_FILE | FS_READ_DIR) & handled_fs;
        let file_ok = FS_EXECUTE
            | FS_WRITE_FILE
            | FS_READ_FILE
            | FS_TRUNCATE
            | FS_IOCTL_DEV
            | FS_RESOLVE_UNIX;
        let paths = self
            .paths
            .iter()
            .map(|rule| (&rule.path, if rule.write { handled_fs } else { read }));
        // Below ABI 9 connecting is not a right a rule can grant.
        let connect = FS_RESOLVE_UNIX & handled_fs;
        let sockets = self
            .sockets
            .iter()
            .filter(|_| connect != 0)
            .map(|path| (path, connect));
        for (path, mut access) in paths.chain(sockets) {
            let Ok(fd) = rustix::fs::open(
                path.as_c_str(),
                rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            ) else {
                continue; // absent paths grant nothing
            };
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
        let needs = power.sandbox.as_ref().unwrap();
        assert!(needs.fs_read.is_empty());
        assert!(needs.fs_write.is_empty());
        assert!(needs.net_connect.is_empty());
        assert!(plan(&power, &lookup).ports.is_empty());

        let syncthing = load("org.tuna.extensions.Syncthing");
        assert!(syncthing.sandbox.is_some());
        let p = plan(&syncthing, &lookup);
        assert_eq!(p.ports, vec![8384]);
        assert!(grants(&p, &rt.join("dconf"), true));
        assert!(grants(&p, &home.join(".config/dconf"), false));
        // The API key is never read (#1657), so its directory stays shut.
        assert!(!grants(&p, &home.join(".config/syncthing"), false));

        // Their settings; the rest goes over D-Bus.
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

        // The bus names each may talk to. Syncthing runs `systemctl
        // --user`, whose socket `dbus-talk` would close.
        for (id, names) in [
            ("PowerStatus", Some(&["org.gnome.SessionManager"][..])),
            (
                "Valent",
                Some(&["org.tunaos.valent", "ca.andyholmes.Valent"][..]),
            ),
            (
                "BudsLink",
                Some(&["org.bluez", "io.github.maniacx.BudsLink"][..]),
            ),
            ("Syncthing", None),
        ] {
            let needs = load(&format!("org.tuna.extensions.{id}")).sandbox.unwrap();
            let declared = needs
                .dbus_talk
                .as_ref()
                .map(|talk| talk.iter().map(String::as_str).collect::<Vec<_>>());
            assert_eq!(declared.as_deref(), names, "{id}");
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
        assert_eq!(
            Status::new(11, false).describe(),
            "filesystem confined, network denied"
        );
        assert_eq!(Status::new(0, false).describe(), "not sandboxed");
        assert_eq!(
            Status::new(9, true).describe(),
            "filesystem confined, network denied, D-Bus filtered"
        );
        assert_eq!(
            Status::new(8, true).describe(),
            "filesystem confined, network denied, D-Bus filter not enforced by this kernel"
        );
        // The proxy runs even without Landlock.
        assert_eq!(
            Status::new(0, true).describe(),
            "filesystem not confined, network not confined, \
             D-Bus filter not enforced by this kernel"
        );
    }

    #[test]
    fn unix_sockets_are_closed_only_for_dbus_talk() {
        for abi in 1..=11 {
            let (plain, size) = ruleset(abi, false);
            assert_eq!(plain.handled_access_fs & FS_RESOLVE_UNIX, 0, "{abi}");
            assert_eq!(plain.scoped, 0, "{abi}");
            assert_eq!(size, if abi >= 4 { 16 } else { 8 }, "{abi}");

            let (talk, talk_size) = ruleset(abi, true);
            let added = talk.handled_access_fs ^ plain.handled_access_fs;
            assert_eq!(added, if abi >= 9 { FS_RESOLVE_UNIX } else { 0 }, "{abi}");
            assert_eq!(talk.handled_access_net, plain.handled_access_net, "{abi}");
            if abi >= 6 {
                assert_eq!((talk.scoped, talk_size), (1, 24), "{abi}");
            } else {
                assert_eq!((talk.scoped, talk_size), (0, size), "{abi}");
            }
        }
    }
}
