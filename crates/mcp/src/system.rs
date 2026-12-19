//! Read-only session facts: what is running and what it logged.
//!
//! Every command runs without a shell, under `timeout`, with arguments the
//! crate builds from validated input.

use std::os::unix::fs::MetadataExt;
use std::process::Command;

use serde_json::{json, Value};

use crate::settings::{ToolError, ToolResult};

/// Most journal lines one call returns.
pub const MAX_LOG_LINES: u64 = 500;
/// Lines returned when the call names none.
pub const DEFAULT_LOG_LINES: u64 = 100;
/// Most bytes of journal text one call returns.
const MAX_LOG_BYTES: usize = 256 * 1024;
/// Journal entries read to find the last Tuna lines in the session stream.
const SESSION_SCAN: u64 = 5000;

/// User units a log call may name: Tuna's own, the GNOME services the
/// session starts (tuna-session.target) and the portals and media stack.
const UNIT_PREFIXES: &[&str] = &[
    "tuna-",
    "org.gnome.SettingsDaemon.",
    "gnome-session",
    "xdg-desktop-portal",
    "xdg-permission-store",
    "pipewire",
    "wireplumber",
    "at-spi-dbus-bus",
];
const UNIT_SUFFIXES: &[&str] = &[".service", ".target", ".scope", ".socket"];

/// Release version stamped at build time: `TUNA_VERSION` (a `vX.Y.Z` tag),
/// else the crate version.
pub fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

fn uid() -> Option<u32> {
    std::fs::metadata("/proc/self").ok().map(|m| m.uid())
}

/// Run `argv` under a 10 s timeout; stdout on success.
fn run(argv: &[&str]) -> Result<String, String> {
    let out = Command::new("timeout")
        .args(["--kill-after=2s", "10s"])
        .args(argv)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("{}: {e}", argv[0]))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "{} failed ({}): {}",
            argv[0],
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Version, session type and the Tuna processes and units running.
pub fn status() -> ToolResult {
    let var = |k: &str| std::env::var(k).ok();
    let desktop = var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let units = run(&[
        "systemctl",
        "--user",
        "list-units",
        "--all",
        "--plain",
        "--no-legend",
        "--no-pager",
        "tuna-*",
        "org.gnome.SettingsDaemon.*",
        "xdg-desktop-portal*",
    ])
    .map(|text| {
        text.lines()
            .filter_map(|line| {
                let mut f = line.split_whitespace();
                Some(
                    json!({"unit": f.next()?, "load": f.next()?, "active": f.next()?,
                            "sub": f.next()?}),
                )
            })
            .collect::<Vec<_>>()
    });
    let compositor = run(&["tuna-compositor", "--version"])
        .ok()
        .map(|v| v.trim().to_owned());
    Ok(json!({
        "tuna_mcp_version": release_version(),
        "compositor_version": compositor,
        "on_tuna_desktop": desktop.split(':').any(|d| d == "Tuna"),
        "session": {
            "XDG_SESSION_TYPE": var("XDG_SESSION_TYPE"),
            "XDG_CURRENT_DESKTOP": var("XDG_CURRENT_DESKTOP"),
            "XDG_SESSION_DESKTOP": var("XDG_SESSION_DESKTOP"),
            "WAYLAND_DISPLAY": var("WAYLAND_DISPLAY"),
            "DISPLAY": var("DISPLAY"),
        },
        "processes": tuna_processes(),
        "units": match units {
            Ok(units) => Value::from(units),
            Err(e) => json!({"error": e}),
        },
    }))
}

/// This user's `tuna-*` processes, from /proc.
fn tuna_processes() -> Vec<Value> {
    let me = uid();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut found: Vec<(u32, String)> = dir
        .flatten()
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            if entry.metadata().ok().map(|m| m.uid()) != me {
                return None;
            }
            let comm = std::fs::read_to_string(entry.path().join("comm")).ok()?;
            if !comm.starts_with("tuna-") {
                return None;
            }
            // comm stops at 15 bytes; argv[0] has the whole name.
            let cmdline = std::fs::read(entry.path().join("cmdline")).ok()?;
            let argv0 = cmdline.split(|b| *b == 0).next().unwrap_or_default();
            let argv0 = String::from_utf8_lossy(argv0);
            let name = argv0.rsplit('/').next().unwrap_or_default();
            let name = if name.starts_with(comm.trim()) {
                name
            } else {
                comm.trim()
            };
            Some((pid, name.to_owned()))
        })
        .collect();
    found.sort();
    found
        .into_iter()
        .map(|(pid, name)| json!({"pid": pid, "name": name}))
        .collect()
}

/// Whether `unit` is a user unit the log tool may read.
pub fn unit_allowed(unit: &str) -> bool {
    unit.len() <= 128
        && unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | ':' | '\\'))
        && !unit.contains("..")
        && UNIT_PREFIXES.iter().any(|p| unit.starts_with(p))
        && UNIT_SUFFIXES.iter().any(|s| unit.ends_with(s))
}

/// Check a log call's arguments; the line count it asks for.
pub fn log_lines(lines: Option<&Value>) -> Result<u64, ToolError> {
    let lines = match lines {
        None | Some(Value::Null) => DEFAULT_LOG_LINES,
        Some(v) => v
            .as_u64()
            .ok_or_else(|| ToolError::new("lines must be a whole number"))?,
    };
    if lines == 0 || lines > MAX_LOG_LINES {
        return Err(ToolError::new(format!(
            "lines must be between 1 and {MAX_LOG_LINES}"
        )));
    }
    Ok(lines)
}

/// The journalctl arguments for a log call. With no unit: this boot's
/// lines from Tuna Desktop's own processes (`tuna-…:` messages under the
/// user's UID, as docs/troubleshooting.md reads them).
pub fn journal_args(unit: Option<&str>, lines: u64, uid: u32) -> Result<Vec<String>, ToolError> {
    let mut args: Vec<String> = vec!["journalctl".into(), "--no-pager".into(), "-b".into()];
    match unit {
        Some(unit) => {
            if !unit_allowed(unit) {
                return Err(ToolError::new(format!(
                    "unit {unit:?} is not a Tuna Desktop session unit; allowed prefixes: {}",
                    UNIT_PREFIXES.join(", ")
                )));
            }
            args.extend(["--user".into(), "-u".into(), unit.into()]);
            args.extend([
                "-o".into(),
                "short-iso".into(),
                "-n".into(),
                lines.to_string(),
            ]);
        }
        None => {
            args.push(format!("_UID={uid}"));
            args.extend([
                "-o".into(),
                "cat".into(),
                "-n".into(),
                SESSION_SCAN.to_string(),
            ]);
        }
    }
    Ok(args)
}

/// The last `lines` journal lines of `unit`, or of the Tuna session.
pub fn recent_logs(unit: Option<&str>, lines: Option<&Value>) -> ToolResult {
    let lines = log_lines(lines)?;
    let uid = uid().ok_or_else(|| ToolError::new("cannot tell this process's user"))?;
    let args = journal_args(unit, lines, uid)?;
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let text = run(&argv).map_err(ToolError::new)?;
    let picked: Vec<&str> = text
        .lines()
        .filter(|line| unit.is_some() || line.starts_with("tuna-"))
        .collect();
    let start = picked.len().saturating_sub(lines as usize);
    let mut out = picked[start..].join("\n");
    let truncated = out.len() > MAX_LOG_BYTES;
    if truncated {
        let mut cut = out.len() - MAX_LOG_BYTES;
        while !out.is_char_boundary(cut) {
            cut += 1;
        }
        out.replace_range(..cut, "");
    }
    Ok(json!({
        "source": unit.unwrap_or("tuna session (journalctl -b _UID, tuna-* lines)"),
        "lines": picked.len() - start,
        "truncated": truncated,
        "text": out,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_line_counts_are_bounded() {
        assert_eq!(log_lines(None), Ok(DEFAULT_LOG_LINES));
        assert_eq!(log_lines(Some(&json!(500))), Ok(500));
        assert!(log_lines(Some(&json!(501))).is_err());
        assert!(log_lines(Some(&json!(0))).is_err());
        assert!(log_lines(Some(&json!(-3))).is_err());
        assert!(log_lines(Some(&json!("10"))).is_err());
    }

    #[test]
    fn only_session_units_reach_journalctl() {
        assert!(unit_allowed("tuna-identityd.service"));
        assert!(unit_allowed("org.gnome.SettingsDaemon.Power.service"));
        assert!(unit_allowed("xdg-desktop-portal-gnome.service"));
        assert!(!unit_allowed("sshd.service"));
        assert!(!unit_allowed("tuna-identityd"));
        assert!(!unit_allowed("-tuna.service"));
        assert!(!unit_allowed("tuna-x.service --system"));
        assert!(!unit_allowed("tuna-x.service;rm"));
        let args = journal_args(Some("tuna-identityd.service"), 20, 1000).unwrap();
        assert_eq!(
            args,
            [
                "journalctl",
                "--no-pager",
                "-b",
                "--user",
                "-u",
                "tuna-identityd.service",
                "-o",
                "short-iso",
                "-n",
                "20"
            ]
        );
        assert!(journal_args(Some("dbus.service"), 20, 1000).is_err());
        let session = journal_args(None, 20, 1000).unwrap();
        assert!(session.contains(&"_UID=1000".to_owned()));
    }
}
