//! The resource-limited systemd scope `tuna-extension-broker` asks for
//! around each extension it launches: `app-tuna-ext-<id>-<pid>.scope` in
//! the user manager's `app.slice`, with memory, task and CPU limits.
//!
//! The in-shell broker does this with GIO (`app_scope::place_extension`
//! in `crates/shell-host`). This crate links no D-Bus library, so it runs
//! `busctl`, as `tuna-session` does. The names and limits are the same; a
//! test in `crates/shell-gtk`, which links both, keeps them equal.

use std::ffi::OsString;
use std::process::{Command, Stdio};

/// Memory ceiling (`MemoryMax`): 512 MiB.
pub const EXTENSION_MEMORY_MAX: u64 = 512 * 1024 * 1024;
/// Swap ceiling (`MemorySwapMax`): none. `MemoryMax` does not count swap, so
/// with any a hog would be paged out at the limit instead of killed.
pub const EXTENSION_MEMORY_SWAP_MAX: u64 = 0;
/// Task ceiling (`TasksMax`).
pub const EXTENSION_TASKS_MAX: u64 = 256;
/// CPU ceiling (`CPUQuotaPerSecUSec`): 100% of one CPU, in microseconds
/// of CPU time per second.
pub const EXTENSION_CPU_QUOTA_USEC: u64 = 1_000_000;

/// systemd unit-name escaping: ASCII letters, digits, `:`, `_` and `.`
/// stay; every other byte becomes `\xNN`.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'_' | b'.') {
            escaped.push(byte as char);
        } else {
            escaped.push_str(&format!("\\x{byte:02x}"));
        }
    }
    escaped
}

/// Unit name for an extension process: `app-tuna-ext-<escaped id>-<pid>.scope`.
pub fn scope_name(id: &str, pid: u32) -> String {
    format!("app-tuna-ext-{}-{pid}.scope", escape(id))
}

/// Whether `cgroup` (`/proc/self/cgroup`) puts this process in the user
/// manager's `session.slice`, where `tuna-session` runs the session.
pub fn in_session_slice(cgroup: &str) -> bool {
    cgroup
        .lines()
        .filter_map(|line| line.strip_prefix("0::"))
        .any(|path| path.contains(".service/session.slice/"))
}

/// `busctl` arguments for the user manager's `StartTransientUnit`: `unit`
/// holding `pid` in `app.slice` with the limits above, collected once it
/// is empty or has failed.
pub fn start_scope_args(unit: &str, pid: u32) -> Vec<String> {
    let pid = pid.to_string();
    let memory = EXTENSION_MEMORY_MAX.to_string();
    let swap = EXTENSION_MEMORY_SWAP_MAX.to_string();
    let tasks = EXTENSION_TASKS_MAX.to_string();
    let cpu = EXTENSION_CPU_QUOTA_USEC.to_string();
    [
        "--user",
        "--timeout=5",
        "call",
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        "ssa(sv)a(sa(sv))",
        unit,
        "fail",
        "8",
        "PIDs",
        "au",
        "1",
        &pid,
        "Slice",
        "s",
        "app.slice",
        "CollectMode",
        "s",
        "inactive-or-failed",
        "Description",
        "s",
        "Tuna Desktop extension",
        "MemoryMax",
        "t",
        &memory,
        "MemorySwapMax",
        "t",
        &swap,
        "TasksMax",
        "t",
        &tasks,
        "CPUQuotaPerSecUSec",
        "t",
        &cpu,
        "0",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// Puts launched extensions in their scopes. Best effort: a failure is
/// logged and the extension keeps running where it was spawned.
#[derive(Debug, Clone)]
pub struct Placer {
    /// The program that makes the D-Bus call.
    pub helper: OsString,
    /// When false, [`Self::place`] does nothing.
    pub enabled: bool,
}

impl Placer {
    /// A placer that runs `busctl`, enabled only when this process is in
    /// `session.slice`: in a nested session or a test, extensions stay
    /// where they start.
    pub fn from_cgroup() -> Self {
        Self {
            helper: "busctl".into(),
            enabled: std::fs::read_to_string("/proc/self/cgroup")
                .is_ok_and(|cgroup| in_session_slice(&cgroup)),
        }
    }

    /// Ask for a scope around the just-launched `pid` of extension `id`.
    /// Returns at once: a short-lived thread runs the helper and reaps it.
    pub fn place(&self, id: &str, pid: u32) {
        if !self.enabled {
            return;
        }
        let unit = scope_name(id, pid);
        let mut command = Command::new(&self.helper);
        command
            .args(start_scope_args(&unit, pid))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        let thread_unit = unit.clone();
        let thread = std::thread::Builder::new()
            .name("extension-scope".into())
            .spawn(move || match command.status() {
                Ok(status) if status.success() => {}
                Ok(status) => log_failure(&thread_unit, format_args!("helper failed: {status}")),
                Err(error) => {
                    log_failure(&thread_unit, format_args!("cannot run the helper: {error}"))
                }
            });
        if let Err(error) = thread {
            log_failure(&unit, format_args!("cannot start a thread: {error}"));
        }
    }
}

fn log_failure(unit: &str, reason: std::fmt::Arguments<'_>) {
    eprintln!("tuna-extension-broker: extension scope {unit}: {reason}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broker_scope_names_escape_the_extension_id() {
        assert_eq!(
            scope_name("org.tuna.extensions.Hello", 77),
            "app-tuna-ext-org.tuna.extensions.Hello-77.scope"
        );
        assert_eq!(scope_name("a-b", 1), "app-tuna-ext-a\\x2db-1.scope");
        assert_eq!(escape("a b/é"), "a\\x20b\\x2f\\xc3\\xa9");
    }

    #[test]
    fn only_a_broker_in_session_slice_places_extensions() {
        assert!(in_session_slice(
            "0::/user.slice/user-1000.slice/user@1000.service/session.slice/tuna-session-2-2563.scope\n"
        ));
        for elsewhere in [
            "0::/user.slice/user-1000.slice/session-2.scope",
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-org.gnome.Ptyxis-7.scope",
            "0::/system.slice/github-runner.service",
            "",
        ] {
            assert!(!in_session_slice(elsewhere), "{elsewhere}");
        }
    }

    #[test]
    fn broker_scope_request_carries_the_pid_slice_and_limits() {
        let args = start_scope_args("app-tuna-ext-x-5.scope", 5);
        assert_eq!(
            args,
            [
                "--user",
                "--timeout=5",
                "call",
                "org.freedesktop.systemd1",
                "/org/freedesktop/systemd1",
                "org.freedesktop.systemd1.Manager",
                "StartTransientUnit",
                "ssa(sv)a(sa(sv))",
                "app-tuna-ext-x-5.scope",
                "fail",
                "8",
                "PIDs",
                "au",
                "1",
                "5",
                "Slice",
                "s",
                "app.slice",
                "CollectMode",
                "s",
                "inactive-or-failed",
                "Description",
                "s",
                "Tuna Desktop extension",
                "MemoryMax",
                "t",
                "536870912",
                "MemorySwapMax",
                "t",
                "0",
                "TasksMax",
                "t",
                "256",
                "CPUQuotaPerSecUSec",
                "t",
                "1000000",
                "0",
            ]
        );
        // The property count busctl reads matches the properties given:
        // three words each (name, signature, value), and PIDs a fourth (the
        // array's length), then the empty auxiliary list.
        let count: usize = args[10].parse().unwrap();
        assert_eq!(args[11..args.len() - 1].len(), 3 * count + 1);
    }
}
