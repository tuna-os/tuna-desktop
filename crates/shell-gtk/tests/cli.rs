//! The built shell binary's command line (#1622): `--help` and
//! `--version` answer without a display, an unknown option is refused,
//! and a shell started with no display exits with an error rather than
//! crashing inside GTK.

use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Output};

const EXE: &str = env!("CARGO_BIN_EXE_tuna-shell-gtk");

/// The shell with no way to reach any display: no Wayland or X11
/// variables, and an empty runtime directory so GDK's `wayland-0`
/// fallback finds nothing.
fn displayless(args: &[&str]) -> Output {
    let runtime = tempfile::tempdir().expect("runtime dir");
    Command::new(EXE)
        .args(args)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .env_remove("GDK_BACKEND")
        .env("XDG_RUNTIME_DIR", runtime.path())
        .output()
        .unwrap_or_else(|err| panic!("tuna-shell-gtk {args:?} runs: {err}"))
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn help_prints_usage_without_a_display() {
    for flag in ["--help", "-h"] {
        let out = displayless(&[flag]);
        assert_eq!(out.status.signal(), None, "{flag} crashed: {out:?}");
        assert!(out.status.success(), "{flag}: {out:?}");
        let text = stdout(&out);
        assert!(text.starts_with("Usage: tuna-shell-gtk"), "{flag}: {text}");
        assert!(text.contains("--version"), "{flag}: {text}");
    }
}

#[test]
fn version_prints_without_a_display() {
    let out = displayless(&["--version"]);
    assert!(out.status.success(), "{out:?}");
    assert!(stdout(&out).starts_with("tuna-shell-gtk "), "{out:?}");
}

#[test]
fn early_watcher_exits_cleanly_outside_tuna_without_a_display() {
    let runtime = tempfile::tempdir().expect("runtime dir");
    let out = Command::new(EXE)
        .arg("--status-notifier-watcher")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .env_remove("GDK_BACKEND")
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env("XDG_CURRENT_DESKTOP", "GNOME")
        .output()
        .unwrap_or_else(|err| panic!("tuna-shell-gtk --status-notifier-watcher runs: {err}"));
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn an_unknown_option_is_refused() {
    let out = displayless(&["--bogus"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        stderr(&out).contains("unknown option \"--bogus\""),
        "{out:?}"
    );
}

#[test]
fn no_display_exits_with_an_error_instead_of_crashing() {
    let out = displayless(&[]);
    assert_eq!(out.status.signal(), None, "crashed: {out:?}");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = stderr(&out);
    assert!(
        err.contains("tuna-shell-gtk: cannot open a display"),
        "{err}"
    );
    assert!(
        err.contains("WAYLAND_DISPLAY and DISPLAY are not set"),
        "{err}"
    );
}
