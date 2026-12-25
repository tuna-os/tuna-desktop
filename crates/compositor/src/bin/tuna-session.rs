//! Session launcher binary (tunaOS image slice).
//!
//! `tuna-session` is what greeters and `wayland-sessions/*.desktop` files
//! execute: it resolves the `tuna-compositor` sibling of this binary (else a
//! `PATH` lookup) and replaces itself with it, pinning `--shell-bin` to the
//! same resolution the compositor would compute. Extra arguments pass
//! through untouched.
//!
//! In a display manager's login, where this process starts in logind's
//! `session-N.scope`, it first splits as gnome-session does: it stays there as
//! the session leader and runs the compositor in `tuna-session-N-PID.scope` under
//! the systemd user manager's `session.slice`, beside GNOME Shell's
//! `org.gnome.Shell@wayland.service`. That is the slice uresourced and
//! systemd-oomd protect for the active user's session, so the compositor, the
//! shell and the lock screen keep their memory and CPU while builds and apps
//! in `app.slice` or `user.slice` contend for them. Anywhere else (a nested or
//! development run, no user manager, `TUNA_SESSION_SLICE=0`) it replaces itself
//! with the compositor as before.

use std::ffi::OsString;
use std::process::ExitCode;

use tuna_compositor::eprintln;
use tuna_compositor::runtime::{current_exe_dir, resolve_shell_bin, sibling_binary};

/// Release version stamped at build time: `TUNA_VERSION` (a `vX.Y.Z` tag or
/// plain `X.Y.Z`) wins, otherwise the crate version. Duplicated per binary on
/// purpose — no shared dependency for a few lines.
fn normalize_version<'a>(raw: Option<&'a str>, fallback: &'a str) -> &'a str {
    match raw {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => fallback,
    }
}

fn release_version() -> &'static str {
    normalize_version(option_env!("TUNA_VERSION"), env!("CARGO_PKG_VERSION"))
}

/// Compositor binary for this session: sibling of the launcher when the
/// install placed them side by side, else a `PATH` lookup at exec time.
fn resolve_compositor_bin() -> std::path::PathBuf {
    if let Some(dir) = current_exe_dir() {
        if let Some(sibling) = sibling_binary(&dir, "tuna-compositor") {
            return sibling;
        }
    }
    std::path::PathBuf::from("tuna-compositor")
}

/// Full child command: compositor, pinned shell, then caller arguments.
fn session_argv(
    compositor: &std::path::Path,
    shell: &std::path::Path,
    extra: &[OsString],
) -> Vec<OsString> {
    let mut argv = Vec::with_capacity(extra.len() + 3);
    argv.push(compositor.as_os_str().to_owned());
    argv.push(OsString::from("--shell-bin"));
    argv.push(shell.as_os_str().to_owned());
    // A login opens on the overview, as GNOME's does.
    argv.push(OsString::from("--startup-overview"));
    argv.extend(extra.iter().cloned());
    argv
}

/// `XDG_CURRENT_DESKTOP` for the session: the display manager's value
/// (from the session file's `DesktopNames=Tuna;GNOME;`) when it set one,
/// else `Tuna:GNOME` (greeters that skip DesktopNames, nested runs).
/// Naming GNOME second makes GNOME-only apps show, GNOME's schema
/// overrides apply, and xdg-desktop-portal pick GNOME's backend, whose
/// Shell and Mutter interfaces Tuna Desktop serves, as Ubuntu's `ubuntu:GNOME`
/// does.
fn current_desktop(set: Option<&std::ffi::OsStr>) -> Option<&'static str> {
    match set {
        Some(value) if !value.is_empty() => None,
        _ => Some("Tuna:GNOME"),
    }
}

/// `XDG_SESSION_TYPE` for the session and every process it starts. A TTY
/// login opens the logind session as `tty` and puts that in the environment,
/// and Wayland-aware toolkits (Qt, Firefox, Electron) read it to choose a
/// backend.
const SESSION_TYPE: &str = "wayland";

/// `TUNA_SESSION_SLICE=0` keeps the whole session in logind's scope.
const SLICE_OPT_OUT: &str = "TUNA_SESSION_SLICE";

/// Set by the leader for its child only: the scope that child moves into
/// before it execs the compositor. Never inherited further.
const CHILD_SCOPE: &str = "TUNA_SESSION_SCOPE";

/// Set by the leader for its child only: the leader's pid, so the child can
/// ask for SIGTERM when the leader dies and check the leader is still there.
#[cfg(target_os = "linux")]
const CHILD_LEADER: &str = "TUNA_SESSION_LEADER";

/// The child's half of `PR_SET_PDEATHSIG`: SIGTERM when the leader dies, set
/// before anything else runs, then a check that the leader did not die first
/// (the death signal would never come). The death signal survives the exec
/// into the compositor.
#[cfg(target_os = "linux")]
fn bind_to_leader() {
    let Some(leader) = std::env::var(CHILD_LEADER)
        .ok()
        .and_then(|pid| pid.parse::<i32>().ok())
    else {
        return;
    };
    if let Err(err) =
        rustix::process::set_parent_process_death_signal(Some(rustix::process::Signal::TERM))
    {
        eprintln!("tuna-session: cannot bind to the session leader: {err}");
    }
    if rustix::process::getppid().map(|pid| pid.as_raw_nonzero().get()) != Some(leader) {
        eprintln!("tuna-session: the session leader is gone; not starting");
        std::process::exit(1);
    }
}

/// How long the child waits for the user manager to move it. A move that
/// has not happened by then leaves the session in logind's scope, as before.
const MOVE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

/// The logind session this process runs in, from `/proc/self/cgroup` on the
/// unified hierarchy: `2` for `0::/user.slice/user-1000.slice/session-2.scope`.
/// `None` anywhere else, including a process the user manager already runs
/// (`user@1000.service/...`, a terminal in `app.slice`) and cgroup v1.
fn logind_session(cgroup: &str) -> Option<&str> {
    let path = cgroup.lines().find_map(|line| line.strip_prefix("0::"))?;
    let mut parts = path.rsplit('/');
    let leaf = parts.next()?;
    let parent = parts.next()?;
    if !(parent.starts_with("user-") && parent.ends_with(".slice")) {
        return None;
    }
    let id = leaf.strip_prefix("session-")?.strip_suffix(".scope")?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(id)
}

/// The compositor's scope for logind session `id`, led by `leader`. The
/// leader's pid keeps it apart from an earlier session's scope that has not
/// emptied yet (a lingering child of an earlier run in the same logind
/// session), as GNOME's `app-gnome-<id>-<pid>.scope` names do.
fn scope_unit(id: &str, leader: u32) -> String {
    format!("tuna-session-{id}-{leader}.scope")
}

/// Whether `cgroup` (`/proc/self/cgroup`) is `unit` in the user manager's
/// `session.slice`.
fn in_session_slice(cgroup: &str, unit: &str) -> bool {
    cgroup
        .lines()
        .filter_map(|line| line.strip_prefix("0::"))
        .any(|path| {
            path.strip_suffix(unit)
                .is_some_and(|parent| parent.ends_with(".service/session.slice/"))
        })
}

/// Whether the session may leave logind's scope: on unless
/// `TUNA_SESSION_SLICE` is `0`.
fn slice_wanted(opt_out: Option<&std::ffi::OsStr>) -> bool {
    opt_out.is_none_or(|value| value != "0")
}

/// `busctl` arguments for the user manager's `StartTransientUnit`: `unit`
/// holding `pid`, in `session.slice` as GNOME Shell's service is, which
/// systemd-oomd kills last (`ManagedOOMPreference=avoid`) and collects once
/// empty. Memory and CPU protection are the slice's: uresourced's
/// `[SessionSlice]` for the active user.
fn start_scope_args(unit: &str, pid: u32) -> Vec<String> {
    let pid = pid.to_string();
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
        "5",
        "PIDs",
        "au",
        "1",
        &pid,
        "Slice",
        "s",
        "session.slice",
        "Description",
        "s",
        "Tuna Desktop session (compositor and shell)",
        "CollectMode",
        "s",
        "inactive-or-failed",
        "ManagedOOMPreference",
        "s",
        "avoid",
        "0",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// The child's half of the split: ask the user manager to move this process
/// into `unit`, then wait until it has (the job runs after the call
/// returns), so the shell and every other child start inside it. Best
/// effort: any failure leaves the session in logind's scope and says so.
#[cfg(target_os = "linux")]
fn enter_session_slice(unit: &str) -> bool {
    use std::process::{Command, Stdio};
    use std::time::Instant;
    let start = Instant::now();
    let child = Command::new("busctl")
        .args(start_scope_args(unit, std::process::id()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn();
    let called = match child {
        Ok(mut child) => loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) if start.elapsed() < MOVE_DEADLINE => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        },
        Err(_) => false,
    };
    if called {
        while start.elapsed() < MOVE_DEADLINE {
            let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
            if in_session_slice(&cgroup, unit) {
                eprintln!("tuna-session: running in session.slice/{unit}");
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    eprintln!("tuna-session: could not move into session.slice/{unit}; staying in logind's scope");
    false
}

/// An exit code for the leader that reports how the compositor ended:
/// its own code, else 128 + the signal that ended it, as a shell reports.
fn leader_exit_code(code: Option<i32>, signal: Option<i32>) -> u8 {
    match (code, signal) {
        (Some(code), _) => u8::try_from(code).unwrap_or(1),
        (None, Some(signal)) => u8::try_from(128 + signal).unwrap_or(1),
        (None, None) => 1,
    }
}

/// What the leader logs once the compositor is gone. A compositor killed
/// outright, or one that calls `exit`, writes nothing itself, and the leader's
/// own exit code reaches no log.
#[cfg(target_os = "linux")]
fn compositor_ended(status: std::process::ExitStatus) -> String {
    format!("tuna-session: the compositor ended: {status}")
}

/// The leader's half: run this binary again as the compositor's process,
/// told which scope to enter, and stay in logind's scope until it exits, as
/// gnome-session's leader stays for gnome-shell. Logind ends the session by
/// stopping its scope, which signals only the leader; the leader passes
/// SIGTERM, SIGINT and SIGHUP on, and if the leader is killed outright the
/// compositor gets SIGTERM (`PR_SET_PDEATHSIG`). `None` when the child could
/// not be started; the caller then execs the compositor itself.
#[cfg(target_os = "linux")]
fn lead(extra: &[OsString], unit: &str, session: &str) -> Option<ExitCode> {
    use std::os::unix::process::ExitStatusExt;
    let exe = std::env::current_exe().ok()?;
    let mut command = std::process::Command::new(exe);
    command.args(extra).env(CHILD_SCOPE, unit);
    // The compositor and its shell find their logind session by this once
    // they are no longer in its scope, as GNOME Shell does.
    if std::env::var_os("XDG_SESSION_ID").is_none_or(|id| id.is_empty()) {
        command.env("XDG_SESSION_ID", session);
    }
    // The child binds itself to this leader (`bind_to_leader`): it asks for
    // SIGTERM when its parent dies and exits if this leader is already gone.
    command.env(CHILD_LEADER, std::process::id().to_string());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            eprintln!("tuna-session: cannot start the session child: {err}");
            return None;
        }
    };
    let pid = child.id() as libc::pid_t;
    match signal_hook::iterator::Signals::new([libc::SIGTERM, libc::SIGINT, libc::SIGHUP]) {
        Ok(mut signals) => {
            let _ = std::thread::Builder::new()
                .name("tuna-session-signals".into())
                .spawn(move || {
                    for signal in signals.forever() {
                        // Our own unreaped child: its pid cannot be reused yet.
                        if let (Some(pid), Some(signal)) = (
                            rustix::process::Pid::from_raw(pid),
                            rustix::process::Signal::from_named_raw(signal),
                        ) {
                            let _ = rustix::process::kill_process(pid, signal);
                        }
                    }
                });
        }
        Err(err) => eprintln!("tuna-session: cannot forward signals: {err}"),
    }
    let status = loop {
        match child.wait() {
            Ok(status) => break status,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                eprintln!("tuna-session: lost the compositor: {err}");
                return Some(ExitCode::FAILURE);
            }
        }
    };
    eprintln!("{}", compositor_ended(status));
    Some(ExitCode::from(leader_exit_code(
        status.code(),
        status.signal(),
    )))
}

fn print_help() {
    println!("tuna-session: launch one Tuna Desktop session (image entry point)");
    println!();
    println!("Usage: tuna-session [--socket NAME] [--width W] [--height H]");
    println!();
    println!("Resolves the tuna-compositor sibling of this binary (else PATH)");
    println!("and replaces itself with it, pinning --shell-bin to the");
    println!("TUNA_SHELL_BIN / sibling / PATH chain. All other arguments");
    println!("pass through to tuna-compositor unchanged.");
    println!();
    println!("Started in a logind session scope (a display manager login), it");
    println!("stays there as the session leader and runs the compositor in");
    println!("tuna-session-<ID>-<PID>.scope in the user manager's session.slice,");
    println!("the slice uresourced and systemd-oomd protect. TUNA_SESSION_SLICE=0");
    println!("keeps the whole session in logind's scope.");
}

fn main() -> ExitCode {
    let extra: Vec<OsString> = std::env::args_os().skip(1).collect();
    if extra.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_help();
        return ExitCode::SUCCESS;
    }
    if extra.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("tuna-session {}", release_version());
        return ExitCode::SUCCESS;
    }
    #[cfg(target_os = "linux")]
    let child_scope = std::env::var(CHILD_SCOPE)
        .ok()
        .filter(|unit| !unit.is_empty());
    #[cfg(target_os = "linux")]
    match &child_scope {
        Some(unit) => {
            bind_to_leader();
            enter_session_slice(unit);
        }
        None if slice_wanted(std::env::var_os(SLICE_OPT_OUT).as_deref()) => {
            let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
            if let Some(session) = logind_session(&cgroup) {
                if let Some(code) = lead(&extra, &scope_unit(session, std::process::id()), session)
                {
                    return code;
                }
            }
        }
        None => {}
    }
    let compositor = resolve_compositor_bin();
    let shell = resolve_shell_bin(None);
    let argv = session_argv(&compositor, &shell, &extra);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut command = std::process::Command::new(&argv[0]);
        command.args(&argv[1..]);
        if let Some(desktop) = current_desktop(std::env::var_os("XDG_CURRENT_DESKTOP").as_deref()) {
            command.env("XDG_CURRENT_DESKTOP", desktop);
        }
        command.env("XDG_SESSION_TYPE", SESSION_TYPE);
        command.env_remove(CHILD_SCOPE);
        #[cfg(target_os = "linux")]
        command.env_remove(CHILD_LEADER);
        let err = command.exec();
        eprintln!(
            "tuna-session: cannot exec {}: {err}",
            argv[0].to_string_lossy()
        );
        ExitCode::FAILURE
    }
    #[cfg(not(unix))]
    {
        match std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .status()
        {
            Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
            Err(err) => {
                eprintln!(
                    "tuna-session: cannot run {}: {err}",
                    argv[0].to_string_lossy()
                );
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_leader_says_how_the_compositor_ended() {
        use std::os::unix::process::ExitStatusExt;
        let ended = |raw| compositor_ended(std::process::ExitStatus::from_raw(raw));
        // Wait statuses: the signal in the low bits, an exit code above them.
        assert!(ended(libc::SIGKILL).starts_with("tuna-session: the compositor ended: signal: 9"));
        assert_eq!(
            ended(3 << 8),
            "tuna-session: the compositor ended: exit status: 3"
        );
    }

    #[test]
    fn the_session_names_gnome_after_tuna() {
        assert_eq!(current_desktop(None), Some("Tuna:GNOME"));
        assert_eq!(
            current_desktop(Some(std::ffi::OsStr::new(""))),
            Some("Tuna:GNOME")
        );
        assert_eq!(
            current_desktop(Some(std::ffi::OsStr::new("Tuna:GNOME"))),
            None
        );
        let file = include_str!("../../../../share/wayland-sessions/tuna.desktop");
        assert!(file.lines().any(|l| l == "DesktopNames=Tuna;GNOME;"));
    }

    #[test]
    fn argv_pins_shell_before_passthrough() {
        let argv = session_argv(
            std::path::Path::new("/usr/bin/tuna-compositor"),
            std::path::Path::new("/usr/bin/tuna-shell-gtk"),
            &[OsString::from("--socket"), OsString::from("s0")],
        );
        let text: Vec<String> = argv
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            text,
            vec![
                "/usr/bin/tuna-compositor",
                "--shell-bin",
                "/usr/bin/tuna-shell-gtk",
                "--startup-overview",
                "--socket",
                "s0",
            ]
        );
    }

    #[test]
    fn argv_without_extra_is_just_the_pin() {
        let argv = session_argv(
            std::path::Path::new("tuna-compositor"),
            std::path::Path::new("tuna-shell-gtk"),
            &[],
        );
        assert_eq!(
            argv.len(),
            4,
            "compositor, --shell-bin, shell, --startup-overview"
        );
    }

    #[test]
    fn sibling_binary_finds_and_rejects() {
        let dir = std::env::temp_dir().join("tuna-session-test");
        std::fs::create_dir_all(&dir).expect("test dir");
        let present = dir.join("present-bin");
        std::fs::write(&present, b"x").expect("test file");
        assert_eq!(sibling_binary(&dir, "present-bin"), Some(present.clone()));
        assert_eq!(sibling_binary(&dir, "absent-bin"), None);
        std::fs::remove_file(&present).expect("cleanup");
        std::fs::remove_dir(&dir).expect("cleanup");
    }
}

#[cfg(test)]
mod slice_tests {
    use super::*;

    #[test]
    fn a_display_manager_login_runs_in_logind_session_scope() {
        assert_eq!(
            logind_session("0::/user.slice/user-1000.slice/session-2.scope\n"),
            Some("2")
        );
        assert_eq!(
            logind_session("0::/user.slice/user-1000.slice/session-c17.scope"),
            Some("c17")
        );
        // Already the user manager's: a terminal, a unit, a nested run.
        for elsewhere in [
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-org.gnome.Ptyxis-42.scope",
            "0::/user.slice/user-1000.slice/user@1000.service/session.slice/tuna-session-2.scope",
            "0::/system.slice/sshd.service",
            "0::/",
            "",
            // cgroup v1 has no unified line to read.
            "1:name=systemd:/user.slice/user-1000.slice/session-2.scope",
            "0::/machine.slice/session-2.scope",
            "0::/user.slice/user-1000.slice/session-2;x.scope",
        ] {
            assert_eq!(logind_session(elsewhere), None, "{elsewhere}");
        }
    }

    #[test]
    fn the_compositor_scope_sits_in_the_user_managers_session_slice() {
        let unit = scope_unit("2", 2563);
        assert_eq!(unit, "tuna-session-2-2563.scope");
        assert!(in_session_slice(
            "0::/user.slice/user-1000.slice/user@1000.service/session.slice/tuna-session-2-2563.scope\n",
            &unit
        ));
        assert!(!in_session_slice(
            "0::/user.slice/user-1000.slice/session-2.scope",
            &unit
        ));
        assert!(!in_session_slice(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/tuna-session-2-2563.scope",
            &unit
        ));
        assert!(!in_session_slice(
            "0::/user.slice/user-1000.slice/user@1000.service/session.slice/tuna-session-2-25630.scope",
            &unit
        ));
    }

    #[test]
    fn the_scope_is_asked_for_with_its_pid_slice_and_oomd_preference() {
        let args = start_scope_args("tuna-session-2.scope", 4242);
        let text = args.join(" ");
        assert!(text.starts_with(
            "--user --timeout=5 call org.freedesktop.systemd1 /org/freedesktop/systemd1 \
             org.freedesktop.systemd1.Manager StartTransientUnit ssa(sv)a(sa(sv)) \
             tuna-session-2.scope fail 5 "
        ));
        assert!(text.contains(" PIDs au 1 4242 "));
        assert!(text.contains(" Slice s session.slice "));
        assert!(text.contains(" CollectMode s inactive-or-failed "));
        assert!(text.contains(" ManagedOOMPreference s avoid "));
        assert!(text.ends_with(" 0"));
        // The property count busctl reads matches the properties given:
        // three words each (name, signature, value), and PIDs a fourth (the
        // array's length), then the empty auxiliary list.
        let count: usize = args[10].parse().unwrap();
        let props = &args[11..args.len() - 1];
        assert_eq!(props.len(), 3 * count + 1);
    }

    #[test]
    fn only_tuna_session_slice_zero_keeps_loginds_scope() {
        assert!(slice_wanted(None));
        assert!(slice_wanted(Some(std::ffi::OsStr::new("1"))));
        assert!(slice_wanted(Some(std::ffi::OsStr::new(""))));
        assert!(!slice_wanted(Some(std::ffi::OsStr::new("0"))));
    }

    #[test]
    fn the_leader_reports_how_the_compositor_ended() {
        assert_eq!(leader_exit_code(Some(0), None), 0);
        assert_eq!(leader_exit_code(Some(3), None), 3);
        assert_eq!(leader_exit_code(None, Some(libc::SIGTERM)), 143);
        assert_eq!(leader_exit_code(None, Some(libc::SIGKILL)), 137);
        assert_eq!(leader_exit_code(None, None), 1);
    }
}

#[cfg(test)]
mod version_tests {
    use super::normalize_version;

    #[test]
    fn tag_prefix_is_stripped() {
        assert_eq!(normalize_version(Some("v1.2.3"), "0.1.0"), "1.2.3");
    }

    #[test]
    fn plain_version_is_kept() {
        assert_eq!(normalize_version(Some("1.2.3"), "0.1.0"), "1.2.3");
    }

    #[test]
    fn missing_or_empty_falls_back() {
        assert_eq!(normalize_version(None, "0.1.0"), "0.1.0");
        assert_eq!(normalize_version(Some(""), "0.1.0"), "0.1.0");
    }
}
