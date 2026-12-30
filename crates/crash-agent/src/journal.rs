//! systemd-coredump's journal entries, as `journalctl -o json` prints them.

use serde_json::Value;

/// systemd-coredump's message id (`SD_MESSAGE_COREDUMP`).
pub const COREDUMP_MESSAGE_ID: &str = "fc2e22bc6ee647b6b90729ab34a250b1";

/// One crash of one of the person's processes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coredump {
    pub pid: u32,
    pub uid: u32,
    /// `COREDUMP_EXE`: the crashed executable's path.
    pub exe: String,
    /// `COREDUMP_COMM`: the process name.
    pub comm: Option<String>,
    /// `COREDUMP_SIGNAL_NAME` (`SIGSEGV`), else the number.
    pub signal: Option<String>,
    /// `COREDUMP_UNIT`: the system unit, when it ran in one.
    pub unit: Option<String>,
    /// `COREDUMP_USER_UNIT`: the user unit (an app's scope), when any.
    pub user_unit: Option<String>,
    /// `COREDUMP_PACKAGE_NAME` and `_VERSION`, from the ELF package note
    /// (systemd 249+), when the binary carries one.
    pub package: Option<String>,
    pub package_version: Option<String>,
    /// `COREDUMP_TIMESTAMP`, else the entry's realtime, in µs since the epoch.
    pub timestamp_usec: Option<u64>,
}

impl Coredump {
    /// Whether it ran from a temporary or scratch directory: someone's
    /// experiment, not something to diagnose.
    pub fn throwaway(&self) -> bool {
        ["/tmp/", "/var/tmp/", "/run/user/", "/run/flatpak/app/"]
            .iter()
            .any(|dir| self.exe.starts_with(dir))
            || self
                .exe
                .split('/')
                .any(|part| part == "scratch" || part == "scratchpad")
    }

    /// The name the notification shows: the executable's file name, else
    /// the process name.
    pub fn app_name(&self) -> String {
        let base = self.exe.rsplit('/').next().unwrap_or("").trim();
        if !base.is_empty() {
            return base.to_owned();
        }
        self.comm.clone().unwrap_or_else(|| "An app".to_owned())
    }

    /// The brief's file stem: time and pid, digits only.
    pub fn brief_id(&self) -> String {
        format!("{}-{}", self.timestamp_usec.unwrap_or(0), self.pid)
    }
}

/// A field's text. journalctl prints a field as a string, as an array of
/// bytes when it is not valid UTF-8, as an array of values when the
/// entry repeats it (the first is taken), and as null when it is too big.
fn text(entry: &Value, field: &str) -> Option<String> {
    let value = entry.get(field)?;
    let s = match value {
        Value::String(s) => s.clone(),
        Value::Array(items) if items.iter().all(Value::is_u64) => {
            let bytes: Vec<u8> = items
                .iter()
                .filter_map(|b| b.as_u64().and_then(|b| u8::try_from(b).ok()))
                .collect();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        Value::Array(items) => return items.first().and_then(|v| v.as_str()).map(str::to_owned),
        _ => return None,
    };
    let s = s.trim().to_owned();
    (!s.is_empty()).then_some(s)
}

fn number<T: std::str::FromStr>(entry: &Value, field: &str) -> Option<T> {
    text(entry, field)?.parse().ok()
}

/// Parse one line of `journalctl -o json`: a coredump of a process `uid`
/// ran, or `None` for anything else (another message, another user's
/// crash, a malformed line).
pub fn parse_entry(line: &str, uid: u32) -> Option<Coredump> {
    let entry: Value = serde_json::from_str(line.trim()).ok()?;
    if text(&entry, "MESSAGE_ID")?.to_ascii_lowercase() != COREDUMP_MESSAGE_ID {
        return None;
    }
    let entry_uid: u32 = number(&entry, "COREDUMP_UID")?;
    if entry_uid != uid {
        return None;
    }
    let exe = text(&entry, "COREDUMP_EXE")?;
    Some(Coredump {
        pid: number(&entry, "COREDUMP_PID")?,
        uid: entry_uid,
        exe,
        comm: text(&entry, "COREDUMP_COMM"),
        signal: text(&entry, "COREDUMP_SIGNAL_NAME").or_else(|| text(&entry, "COREDUMP_SIGNAL")),
        unit: text(&entry, "COREDUMP_UNIT"),
        user_unit: text(&entry, "COREDUMP_USER_UNIT"),
        package: text(&entry, "COREDUMP_PACKAGE_NAME"),
        package_version: text(&entry, "COREDUMP_PACKAGE_VERSION"),
        timestamp_usec: number(&entry, "COREDUMP_TIMESTAMP")
            .or_else(|| number(&entry, "__REALTIME_TIMESTAMP")),
    })
}

/// The journalctl that follows new coredumps of `uid`'s processes, none
/// of the past ones.
pub fn follow_argv(uid: u32) -> Vec<String> {
    vec![
        "journalctl".into(),
        "--follow".into(),
        "--lines=0".into(),
        "--output=json".into(),
        "--no-pager".into(),
        format!("MESSAGE_ID={COREDUMP_MESSAGE_ID}"),
        format!("COREDUMP_UID={uid}"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../tests/fixtures/coredump.jsonl");

    fn lines() -> Vec<&'static str> {
        FIXTURE.lines().filter(|l| !l.trim().is_empty()).collect()
    }

    #[test]
    fn a_coredump_entry_parses_from_journalctl_json() {
        let dump = parse_entry(lines()[0], 1000).unwrap();
        assert_eq!(
            dump,
            Coredump {
                pid: 48213,
                uid: 1000,
                exe: "/usr/bin/gnome-text-editor".into(),
                comm: Some("gnome-text-edit".into()),
                signal: Some("SIGSEGV".into()),
                unit: Some("user@1000.service".into()),
                user_unit: Some("app-gnome-org.gnome.TextEditor-48213.scope".into()),
                package: Some("gnome-text-editor".into()),
                package_version: Some("49.1-1.fc43".into()),
                timestamp_usec: Some(1_765_800_000_123_456),
            }
        );
        assert_eq!(dump.app_name(), "gnome-text-editor");
        assert_eq!(dump.brief_id(), "1765800000123456-48213");
    }

    #[test]
    fn byte_arrays_repeats_and_missing_fields_are_handled() {
        // COREDUMP_EXE as a byte array, a repeated COMM, no signal name.
        let dump = parse_entry(lines()[1], 1000).unwrap();
        assert_eq!(dump.exe, "/opt/app/bin/viewer");
        assert_eq!(dump.comm.as_deref(), Some("viewer"));
        assert_eq!(dump.signal.as_deref(), Some("6"));
        assert_eq!(dump.package, None);
        assert_eq!(dump.timestamp_usec, Some(1_765_800_100_000_000));
    }

    #[test]
    fn other_users_other_messages_and_junk_are_ignored() {
        let l = lines();
        assert_eq!(parse_entry(l[0], 1001), None, "another user's crash");
        assert_eq!(parse_entry(l[2], 1000), None, "not a coredump message");
        assert_eq!(parse_entry(l[3], 1000), None, "no COREDUMP_UID");
        assert_eq!(parse_entry("not json", 1000), None);
        assert_eq!(parse_entry("", 1000), None);
    }

    #[test]
    fn programs_in_temporary_or_scratch_directories_are_throwaway() {
        let at = |exe: &str| Coredump {
            exe: exe.to_owned(),
            ..parse_entry(lines()[0], 1000).unwrap()
        };
        for exe in [
            "/tmp/repro",
            "/var/tmp/a/repro",
            "/run/flatpak/app/a.b.C/x/scratchpad/repro",
            "/home/u/.tool/scratch/1/bin/shell",
        ] {
            assert!(at(exe).throwaway(), "{exe}");
        }
        for exe in [
            "/usr/bin/gnome-text-editor",
            "/app/bin/viewer",
            "/home/u/tmpl/a",
        ] {
            assert!(!at(exe).throwaway(), "{exe}");
        }
    }

    #[test]
    fn the_follower_asks_only_for_new_coredumps_of_this_user() {
        let argv = follow_argv(1000);
        assert_eq!(argv[0], "journalctl");
        assert!(argv.contains(&"--follow".to_owned()));
        assert!(argv.contains(&"--lines=0".to_owned()));
        assert!(argv.contains(&"--output=json".to_owned()));
        assert!(argv.contains(&"MESSAGE_ID=fc2e22bc6ee647b6b90729ab34a250b1".to_owned()));
        assert!(argv.contains(&"COREDUMP_UID=1000".to_owned()));
    }
}
