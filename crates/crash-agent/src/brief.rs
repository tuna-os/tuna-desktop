//! The crash brief the agent reads: `coredumpctl info`, the package, the
//! Tuna version and the unit's last journal lines, written to
//! `$XDG_RUNTIME_DIR/tuna-crash/<id>.md`. Never the core file itself.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::journal::Coredump;

/// Journal lines of the crashed unit the brief carries.
pub const JOURNAL_LINES: u32 = 200;
/// The most a section keeps of a command's output.
pub const SECTION_LIMIT: usize = 64 * 1024;
/// How long one command may take.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);

/// What goes into a brief.
#[derive(Debug, Clone, Default)]
pub struct Brief {
    /// `coredumpctl info` output.
    pub info: String,
    /// "name version" when known.
    pub package: Option<String>,
    pub tuna_version: String,
    /// The unit's last journal lines.
    pub journal: String,
    /// What the journal lines are of (`app-….scope`, `_PID=…`).
    pub journal_source: String,
}

/// `coredumpctl info` for the crash.
pub fn info_argv(dump: &Coredump) -> Vec<String> {
    vec![
        "coredumpctl".into(),
        "--no-pager".into(),
        "--no-legend".into(),
        "info".into(),
        format!("COREDUMP_PID={}", dump.pid),
        format!("COREDUMP_UID={}", dump.uid),
    ]
}

/// The last [`JOURNAL_LINES`] of the crashed unit up to the crash, and
/// what they are of: the user unit (the app's scope), else the system
/// unit, else the process.
pub fn journal_argv(dump: &Coredump) -> (Vec<String>, String) {
    let mut argv: Vec<String> = vec![
        "journalctl".into(),
        "--no-pager".into(),
        "--output=short-iso".into(),
        format!("--lines={JOURNAL_LINES}"),
    ];
    if let Some(usec) = dump.timestamp_usec {
        argv.push(format!("--until=@{}", usec / 1_000_000 + 1));
    }
    let source = if let Some(unit) = &dump.user_unit {
        argv.push(format!("--user-unit={unit}"));
        unit.clone()
    } else if let Some(unit) = dump.unit.as_ref().filter(|u| !u.starts_with("user@")) {
        argv.push(format!("--unit={unit}"));
        unit.clone()
    } else {
        argv.push(format!("_PID={}", dump.pid));
        format!("_PID={}", dump.pid)
    };
    (argv, source)
}

/// Package queries for an executable no package note names, tried in
/// order with the first that is installed.
pub fn package_queries(exe: &str) -> Vec<Vec<String>> {
    vec![
        vec![
            "rpm".into(),
            "-qf".into(),
            "--queryformat".into(),
            "%{NAME} %{VERSION}-%{RELEASE}".into(),
            exe.into(),
        ],
        vec!["pacman".into(), "-Qo".into(), exe.into()],
        vec!["dpkg".into(), "-S".into(), exe.into()],
    ]
}

/// A fence longer than any backtick run in `text`.
fn fence(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

fn clip(text: &str) -> &str {
    if text.len() <= SECTION_LIMIT {
        return text;
    }
    let mut end = SECTION_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn section(out: &mut String, title: &str, body: &str) {
    let body = clip(body.trim_end());
    let body = if body.is_empty() { "(nothing)" } else { body };
    let fence = fence(body);
    out.push_str(&format!("\n## {title}\n\n{fence}text\n{body}\n{fence}\n"));
}

/// The brief's Markdown.
pub fn render(dump: &Coredump, brief: &Brief) -> String {
    let mut out = format!("# Crash brief: {}\n\n", dump.app_name());
    let mut field = |name: &str, value: &str| out.push_str(&format!("- {name}: `{value}`\n"));
    field("Executable", &dump.exe);
    if let Some(comm) = &dump.comm {
        field("Process name", comm);
    }
    field("PID", &dump.pid.to_string());
    if let Some(signal) = &dump.signal {
        field("Signal", signal);
    }
    if let Some(unit) = dump.user_unit.as_ref().or(dump.unit.as_ref()) {
        field("Unit", unit);
    }
    field("Package", brief.package.as_deref().unwrap_or("unknown"));
    if let Some(usec) = dump.timestamp_usec {
        field("Time (µs since the epoch)", &usec.to_string());
    }
    field("Tuna Desktop", &brief.tuna_version);
    out.push_str(
        "\nThe core file is not included. `coredumpctl debug` with the PID above opens it \
         in a debugger if needed.\n",
    );
    section(&mut out, "coredumpctl info", &brief.info);
    section(
        &mut out,
        &format!(
            "Journal (last {JOURNAL_LINES} lines of {})",
            brief.journal_source
        ),
        &brief.journal,
    );
    out
}

/// The package from the dump's package note, else `query`'s answer.
pub fn package(dump: &Coredump, query: impl FnOnce() -> Option<String>) -> Option<String> {
    match (&dump.package, &dump.package_version) {
        (Some(name), Some(version)) => Some(format!("{name} {version}")),
        (Some(name), None) => Some(name.clone()),
        _ => query(),
    }
}

/// The briefs' directory, `<runtime>/tuna-crash`, made private to the
/// person. Refuses one that is a symlink or someone else's.
pub fn brief_dir(runtime: &Path) -> io::Result<PathBuf> {
    if !runtime.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "XDG_RUNTIME_DIR is not absolute",
        ));
    }
    let dir = runtime.join("tuna-crash");
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = fs::symlink_metadata(&dir)?;
    let own = fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(u32::MAX);
    if !meta.is_dir() || meta.uid() != own || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private directory", dir.display()),
        ));
    }
    Ok(dir)
}

/// Write `content` to `<dir>/<id>.md`, readable by the person only. A
/// brief already there (the same crash offered twice) is replaced.
pub fn write(dir: &Path, id: &str, content: &str) -> io::Result<PathBuf> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit() || c == '-') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad brief id"));
    }
    let path = dir.join(format!("{id}.md"));
    match fs::symlink_metadata(&path) {
        Ok(_) => fs::remove_file(&path)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(content.as_bytes())?;
    Ok(path)
}

/// Run `argv`, returning its standard output (at most [`SECTION_LIMIT`]
/// bytes kept), or `None` when it cannot start, fails or outlives
/// `timeout` (it is killed).
pub fn capture(argv: &[String], timeout: Duration) -> Option<String> {
    let (program, args) = argv.split_first()?;
    let mut child = Command::new(program)
        .args(args)
        .env("SYSTEMD_COLORS", "0")
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = (&mut stdout)
            .take(4 * SECTION_LIMIT as u64)
            .read_to_end(&mut out);
        // Drain the rest so the command is never blocked on a full pipe.
        let _ = io::copy(&mut stdout, &mut io::sink());
        out
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = reader.join().ok()?;
    let status = status?;
    let text = String::from_utf8_lossy(&out);
    (status.success()).then(|| clip(&text).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::parse_entry;

    fn dump() -> Coredump {
        let line = include_str!("../tests/fixtures/coredump.jsonl")
            .lines()
            .next()
            .unwrap();
        parse_entry(line, 1000).unwrap()
    }

    #[test]
    fn the_brief_names_the_crash_and_never_the_core() {
        let d = dump();
        let brief = Brief {
            info: "           PID: 48213 (gnome-text-edit)\n       Storage: /var/lib/systemd/coredump/core.zst (present)".into(),
            package: package(&d, || panic!("the package note answers")),
            tuna_version: "0.9.0".into(),
            journal: "line with ``` fence".into(),
            journal_source: "app-gnome-org.gnome.TextEditor-48213.scope".into(),
        };
        let md = render(&d, &brief);
        assert!(md.starts_with("# Crash brief: gnome-text-editor\n"));
        assert!(md.contains("- Executable: `/usr/bin/gnome-text-editor`"));
        assert!(md.contains("- Signal: `SIGSEGV`"));
        assert!(md.contains("- Package: `gnome-text-editor 49.1-1.fc43`"));
        assert!(md.contains("- Tuna Desktop: `0.9.0`"));
        assert!(md.contains("## coredumpctl info"));
        assert!(
            md.contains("Journal (last 200 lines of app-gnome-org.gnome.TextEditor-48213.scope)")
        );
        // A fence in the journal cannot close the brief's own.
        assert!(md.contains("````text\nline with ``` fence\n````"));
        assert!(md.contains("The core file is not included."));
    }

    #[test]
    fn commands_target_the_crash() {
        let d = dump();
        let info = info_argv(&d);
        assert_eq!(info[0], "coredumpctl");
        assert!(info.contains(&"COREDUMP_PID=48213".to_owned()));
        assert!(info.contains(&"COREDUMP_UID=1000".to_owned()));
        let (argv, source) = journal_argv(&d);
        assert_eq!(source, "app-gnome-org.gnome.TextEditor-48213.scope");
        assert!(argv.contains(&"--user-unit=app-gnome-org.gnome.TextEditor-48213.scope".to_owned()));
        assert!(argv.contains(&"--lines=200".to_owned()));
        assert!(argv.contains(&"--until=@1765800001".to_owned()));
        let mut bare = d.clone();
        bare.user_unit = None;
        assert_eq!(
            journal_argv(&bare).1,
            "_PID=48213",
            "user@.service is the manager, not the app"
        );
        bare.unit = Some("foo.service".into());
        assert!(journal_argv(&bare)
            .0
            .contains(&"--unit=foo.service".to_owned()));
        let mut unpackaged = d.clone();
        unpackaged.package = None;
        assert_eq!(
            package(&unpackaged, || Some("q 1".into())).as_deref(),
            Some("q 1")
        );
        assert_eq!(package_queries("/usr/bin/x")[0][0], "rpm");
    }

    #[test]
    fn briefs_are_private_files_in_a_private_directory() {
        let runtime = std::env::temp_dir().join(format!("tuna-crash-test-{}", std::process::id()));
        fs::create_dir_all(&runtime).unwrap();
        let dir = brief_dir(&runtime).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        let path = write(&dir, "1-2", "hello").unwrap();
        assert_eq!(path, dir.join("1-2.md"));
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            write(&dir, "1-2", "again")
                .map(|p| fs::read_to_string(p).unwrap())
                .unwrap(),
            "again"
        );
        assert!(write(&dir, "../x", "no").is_err());
        assert!(write(&dir, "", "no").is_err());
        assert!(brief_dir(Path::new("relative")).is_err());
        fs::remove_dir_all(&runtime).unwrap();
    }

    #[test]
    fn capture_keeps_output_and_gives_up_on_failure_or_timeout() {
        let echo = ["sh".to_owned(), "-c".into(), "echo hi".into()];
        assert_eq!(capture(&echo, COMMAND_TIMEOUT).as_deref(), Some("hi\n"));
        let fail = ["sh".to_owned(), "-c".into(), "exit 3".into()];
        assert_eq!(capture(&fail, COMMAND_TIMEOUT), None);
        let slow = ["sleep".to_owned(), "5".into()];
        assert_eq!(capture(&slow, Duration::from_millis(100)), None);
        assert_eq!(
            capture(&["/nonexistent/tool".to_owned()], COMMAND_TIMEOUT),
            None
        );
    }
}
