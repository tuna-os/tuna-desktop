//! The command line of `tuna-clouddrive` and its user unit, without a bus. The
//! running process is tested in `contract.rs`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tuna_clouddrive::service;

const UNIT: &str = "share/systemd/user/tuna-clouddrive.service";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run(arguments: &[&str], home: &str) -> Output {
    // No bus and no folder: one that got as far as serving would fail.
    Command::new(env!("CARGO_BIN_EXE_tuna-clouddrive"))
        .args(arguments)
        .env("HOME", home)
        .env("XDG_STATE_HOME", "/nonexistent/state")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .output()
        .unwrap()
}

#[test]
fn version_and_help_are_printed_without_a_bus() {
    let stamp = option_env!("TUNA_VERSION").filter(|version| !version.is_empty());
    let version = stamp.map_or(env!("CARGO_PKG_VERSION"), |version| {
        version.strip_prefix('v').unwrap_or(version)
    });
    let output = run(&["--version"], "/nonexistent");
    assert!(output.status.success(), "{output:?}");
    let printed = String::from_utf8(output.stdout).unwrap();
    assert_eq!(printed, format!("tuna-clouddrive {version}\n"));

    let output = run(&["--help"], "/nonexistent");
    assert!(output.status.success(), "{output:?}");
    let printed = String::from_utf8(output.stdout).unwrap();
    assert!(printed.contains(service::NAME), "{printed}");
    assert!(printed.contains("--placeholders"), "{printed}");
}

#[test]
fn a_wrong_start_fails_without_repeating_what_it_was_given() {
    for (arguments, home, code) in [
        (&["--private"][..], "/nonexistent", 2),
        (&["--placeholders", "private"][..], "/nonexistent", 2),
        (&["--placeholders"][..], "private", 1),
        (&["--placeholders"][..], "/nonexistent/private", 1),
        (&[][..], "private", 1),
        (&[][..], "/nonexistent/private", 1),
    ] {
        let output = run(arguments, home);
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let errors = String::from_utf8(output.stderr).unwrap();
        assert!(errors.starts_with("tuna-clouddrive: "), "{errors}");
        assert!(!errors.contains("private"), "{errors}");
        assert!(!errors.contains("nonexistent"), "{errors}");
    }
}

#[test]
fn the_unit_fits_the_service_and_nothing_starts_it() {
    let unit = std::fs::read_to_string(repository().join(UNIT)).unwrap();
    let has_line = |line: &str| unit.lines().any(|other| other.trim() == line);
    for line in [
        "Type=dbus",
        &format!("BusName={}", service::NAME),
        "ExecStart=/usr/bin/tuna-clouddrive",
        // It has app passwords in memory.
        "LimitCORE=0",
    ] {
        assert!(has_line(line), "{UNIT} lacks {line}");
    }
    assert!(!has_line("[Install]"));

    let activation = repository().join("share/dbus-1/services");
    let mut files = 0;
    for file in std::fs::read_dir(activation).unwrap() {
        let path = file.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(service::NAME), "{path:?} starts it");
        files += 1;
    }
    assert!(files > 0);
}
